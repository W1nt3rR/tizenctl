/-
Specification of `tizen-levels` (crates/levels/src/lib.rs) for Anneal.

Every function is total: for every possible input it returns, without
undefined behaviour, without a panic and without looping. On top of that:

* `add a b` is `a + b` limited to the `i64` range, i.e. saturating addition.
* `clamp v lo hi` is `v` limited to `lo..=hi` whenever `lo <= hi`.
* `step c d lo hi` is `c + d` limited to `lo..=hi` whenever `lo <= hi`, where
  `c + d` is the exact mathematical sum: nothing wraps on the way.

Values are mathematical integers (`Int`); `i64 n` is the Rust `i64` holding
`n`. Functions are found by their Rust path, not by position.
-/
module
prelude
public import Trusted.MirSemantics

@[expose] public section

namespace Spec

open Trusted.MirAst Trusted.MirSemantics

def i64Min : Int := -9223372036854775808
def i64Max : Int := 9223372036854775807

/-- `n` fits in an `i64`. -/
def InI64 (n : Int) : Prop := i64Min ≤ n ∧ n ≤ i64Max

/-- The Rust `i64` holding `n` (two's complement, as rustc stores it). -/
noncomputable def i64 (n : Int) : Val := .scalar ⟨.i64, true, truncateBits .i64 (bvOfInt 128 n)⟩

/-- Calling `p.bodies[defId]` on `args` always terminates and always returns
`ret`: no fault, no divergence, no other outcome. -/
def RunsTo (p : Program) (defId : DefId) (args : List Val) (ret : Val) : Prop :=
  SatisfiesPost (entryProgForBody p defId) { args := args }
      (fun out => out = .returned ⟨ret, ⟨[]⟩⟩) ∧
    ¬ Diverges (entryProgForBody p defId) { args := args } ∧
    Behavior (entryProgForBody p defId) { args := args } (.returned ⟨ret, ⟨[]⟩⟩)

/-- `p` has a function at Rust path `path`, and `holds` is true of it. -/
def Fn (p : Program) (path : String) (holds : DefId → Prop) : Prop :=
  ∃ defId body, getElem? p.bodies defId = some body ∧ body.identity = path ∧ holds defId

def addSpec (p : Program) : Prop :=
  Fn p "rust-path-v1::add" fun f =>
    ∀ a b, InI64 a → InI64 b →
      RunsTo p f [i64 a, i64 b] (i64 (max i64Min (min i64Max (a + b))))

def clampSpec (p : Program) : Prop :=
  Fn p "rust-path-v1::clamp" fun f =>
    ∀ v lo hi, InI64 v → InI64 lo → InI64 hi →
      ∃ r, RunsTo p f [i64 v, i64 lo, i64 hi] (i64 r) ∧
        (lo ≤ hi → r = max lo (min hi v))

def stepSpec (p : Program) : Prop :=
  Fn p "rust-path-v1::step" fun f =>
    ∀ c d lo hi, InI64 c → InI64 d → InI64 lo → InI64 hi →
      ∃ r, RunsTo p f [i64 c, i64 d, i64 lo, i64 hi] (i64 r) ∧
        (lo ≤ hi → r = max lo (min hi (c + d)))

noncomputable def specs : Specs where
  safety := fun _ _ => True
  property := fun p => addSpec p ∧ clampSpec p ∧ stepSpec p

end Spec

end
