/-
Proof that `tizen-levels` meets `Spec.lean`, checked by Anneal.

Each function is run symbolically with Anneal's `symProgExecTree`, which turns
its captured MIR into a tree of branch conditions and return values; Lean checks
that tree by `rfl`. The proof then shows that on every path, for every input,
the returned value is the one the spec asks for. The calls in `step` are
summarised by the already-proven behaviour of `add` and `clamp`.

The arithmetic is done on mathematical integers: `valOf env i` is the integer
held by argument `i`, and the lemmas in the first section move between `i64`
bit patterns and integers.
-/
module
prelude
public import Expected
import Anneal.MirSymExec.SymTree
import Anneal.MirWp.Scalars
import Anneal.MirWp.Reflection
import Init.Omega
import Init.RCases
import Init.Data.BitVec.Bootstrap

namespace Proof

open Trusted.MirAst Trusted.MirSemantics Anneal.MirSymExec Anneal.MirSymExecCall
  Anneal.MirSymExec.SymTree Anneal.MirWp Anneal.MirTotal

abbrev P := Captured.program

/-! ## `i64` bit patterns and integers -/

theorem mod64 : intWidthModulus .i64 = 18446744073709551616 := rfl
theorem half64 : intWidthHalfModulus .i64 = 9223372036854775808 := rfl

theorem inI64_iff (n : Int) :
    Spec.InI64 n ↔ -9223372036854775808 ≤ n ∧ n ≤ 9223372036854775807 := Iff.rfl

/-- The `i64` scalar holding `n`. -/
noncomputable abbrev sv (n : Int) : ScalarVal :=
  ⟨.i64, true, truncateBits .i64 (bvOfInt 128 n)⟩

/-- In-range integers survive the trip through `i64` bits. -/
theorem decode_i64 {n : Int} (h : Spec.InI64 n) : decodeScalar (sv n) = n := by
  rw [inI64_iff] at h
  cases n with
  | ofNat a =>
    have hT := truncateBits_bvOfInt_ofNat_toNat .i64 a
    rw [mod64] at hT
    simp only [Int.ofNat_eq_natCast] at h
    have hmod : Nat.mod a 18446744073709551616 = a := Nat.mod_eq_of_lt (by omega)
    rw [hmod] at hT
    rw [decodeScalar_signed_of_lt_half (by rw [hT, half64]; omega), hT]
  | negSucc m =>
    have hT := truncateBits_bvOfInt_negSucc_toNat .i64 m
    rw [mod64] at hT
    simp only [Int.negSucc_eq] at h
    have hmod : Nat.mod m 18446744073709551616 = m := Nat.mod_eq_of_lt (by omega)
    rw [hmod] at hT
    rw [decodeScalar_signed_of_ge_half (by rw [hT, half64]; omega) (by rw [hT, mod64]; omega),
      hT, mod64]
    have hk : 18446744073709551616 - (18446744073709551616 - (m + 1)) - 1 = m := by omega
    rw [hk]

/-- Every valid `i64` bit pattern encodes its decoded value. -/
theorem encode_decode {b : BitVec 128} (hb : b.toNat < intWidthModulus .i64) :
    truncateBits .i64 (bvOfInt 128 (decodeScalar ⟨.i64, true, b⟩)) = b := by
  rw [mod64] at hb
  apply BitVec.eq_of_toNat_eq
  cases Nat.lt_or_ge b.toNat 9223372036854775808 with
  | inl hlt =>
    rw [decodeScalar_signed_of_lt_half (by rw [half64]; exact hlt),
      truncateBits_bvOfInt_ofNat_toNat, mod64]
    exact Nat.mod_eq_of_lt hb
  | inr hge =>
    rw [decodeScalar_signed_of_ge_half (by rw [half64]; exact hge) (by rw [mod64]; exact hb),
      truncateBits_bvOfInt_negSucc_toNat, mod64]
    have hk : Nat.mod (18446744073709551616 - b.toNat - 1) 18446744073709551616 =
        18446744073709551616 - b.toNat - 1 := Nat.mod_eq_of_lt (by omega)
    rw [hk]
    omega

/-- Every valid `i64` bit pattern decodes into the `i64` range. -/
theorem decode_range {b : BitVec 128} (hb : b.toNat < intWidthModulus .i64) :
    Spec.InI64 (decodeScalar ⟨.i64, true, b⟩) := by
  rw [inI64_iff]
  rw [mod64] at hb
  cases Nat.lt_or_ge b.toNat 9223372036854775808 with
  | inl hlt =>
    rw [decodeScalar_signed_of_lt_half (by rw [half64]; exact hlt)]
    simp only [Int.ofNat_eq_natCast]
    omega
  | inr hge =>
    rw [decodeScalar_signed_of_ge_half (by rw [half64]; exact hge) (by rw [mod64]; exact hb),
      mod64]
    simp only [Int.negSucc_eq]
    omega

theorem toNat_sv (n : Int) : (sv n).bits.toNat < intWidthModulus .i64 := by
  show (truncateBits .i64 _).toNat < _
  rw [toNat_truncateBits]
  exact Nat.mod_lt _ (by rw [mod64]; decide)

theorem checkVal_i64 (n : Int) : checkVal (Spec.i64 n) (.int .i64 true) = true :=
  checkVal_scalar_of_toNat_lt (toNat_sv n)

/-- Every well-typed `i64` argument is `Spec.i64 n` for an in-range `n`. -/
theorem i64_of_checkVal {x : Val} (h : checkVal x (.int .i64 true) = true) :
    ∃ n, Spec.InI64 n ∧ x = Spec.i64 n := by
  obtain ⟨bits, rfl, ht⟩ := checkVal_int_iff.mp h
  have hlt : bits.toNat < intWidthModulus .i64 := by
    rw [← ht, toNat_truncateBits]
    exact Nat.mod_lt _ (by rw [mod64]; decide)
  refine ⟨_, decode_range hlt, ?_⟩
  show Val.scalar ⟨.i64, true, bits⟩ =
    Val.scalar ⟨.i64, true, truncateBits .i64 (bvOfInt 128 _)⟩
  rw [encode_decode hlt]

/-! ## Evaluating symbolic values -/

noncomputable def v (i : Nat) : SymScalar := .var i .i64 true
noncomputable def litI (bits : Nat) : SymScalar := .lit ⟨.i64, true, BitVec.ofNat 128 bits⟩

/-- The integer that symbolic `i64` variable `i` holds under `env`. -/
noncomputable def valOf (env : SymEnv) (i : Nat) : Int := decodeScalar ((v i).eval env)

theorem var_bits (env : SymEnv) (i : Nat) :
    ∃ b, (v i).eval env = ⟨.i64, true, b⟩ ∧ b.toNat < intWidthModulus .i64 := by
  unfold v SymScalar.eval
  cases env i with
  | scalar s =>
    refine ⟨_, rfl, ?_⟩
    rw [truncateBitsComp_eq, toNat_truncateBits]
    exact Nat.mod_lt _ (by rw [mod64]; decide)
  | _ => exact ⟨_, rfl, by rw [mod64]; decide⟩

theorem var_eval (env : SymEnv) (i : Nat) : (v i).eval env = sv (valOf env i) := by
  obtain ⟨b, hb, hlt⟩ := var_bits env i
  unfold valOf
  rw [hb]
  show _ = (⟨.i64, true, truncateBits .i64 (bvOfInt 128 _)⟩ : ScalarVal)
  rw [encode_decode hlt]

theorem var_val (env : SymEnv) (i : Nat) :
    (SymVal.scalar (v i)).eval env = Spec.i64 (valOf env i) := by
  show Val.scalar ((v i).eval env) = _
  rw [var_eval]
  rfl

theorem valOf_range (env : SymEnv) (i : Nat) : Spec.InI64 (valOf env i) := by
  obtain ⟨b, hb, hlt⟩ := var_bits env i
  unfold valOf
  rw [hb]
  exact decode_range hlt

theorem valOf_i64 {env : SymEnv} {i : Nat} {n : Int} (h : env i = Spec.i64 n)
    (hn : Spec.InI64 n) : valOf env i = n := by
  unfold valOf v SymScalar.eval
  rw [h]
  dsimp only [Spec.i64]
  rw [truncateBitsComp_eq, truncateBits_idem]
  exact decode_i64 hn

theorem lt_eval {env : SymEnv} {l r : SymScalar} {x y : Int}
    (hl : l.eval env = sv x) (hr : r.eval env = sv y) (hx : Spec.InI64 x) (hy : Spec.InI64 y) :
    (SymBool.cmp .lt l r).eval env = decide (x < y) := by
  have hc := (evalBinOp_cmp_eq .i64 true (sv x).bits (sv y).bits).2.2.1
  rw [decode_i64 hx, decode_i64 hy] at hc
  unfold SymBool.eval
  rw [hl, hr, evalBinOpComp_eq, hc]

theorem gt_eval {env : SymEnv} {l r : SymScalar} {x y : Int}
    (hl : l.eval env = sv x) (hr : r.eval env = sv y) (hx : Spec.InI64 x) (hy : Spec.InI64 y) :
    (SymBool.cmp .gt l r).eval env = decide (x > y) := by
  have hc := (evalBinOp_cmp_eq .i64 true (sv x).bits (sv y).bits).2.2.2.2.1
  rw [decode_i64 hx, decode_i64 hy] at hc
  unfold SymBool.eval
  rw [hl, hr, evalBinOpComp_eq, hc]

/-- `+` on in-range operands is the integer sum, wrapped to `i64`. -/
theorem add_eval {env : SymEnv} {l r : SymScalar} {x y : Int}
    (hl : l.eval env = sv x) (hr : r.eval env = sv y) (hx : Spec.InI64 x) (hy : Spec.InI64 y) :
    (SymScalar.binOp .add l r).eval env = sv (x + y) := by
  have hc := evalBinOp_add_eq .i64 true (sv x).bits (sv y).bits
  rw [decode_i64 hx, decode_i64 hy] at hc
  unfold SymScalar.eval
  rw [hl, hr]
  simp only [evalBinOpComp_eq, hc]

/-- `-` on in-range operands is the integer difference, wrapped to `i64`. -/
theorem sub_eval {env : SymEnv} {l r : SymScalar} {x y : Int}
    (hl : l.eval env = sv x) (hr : r.eval env = sv y) (hx : Spec.InI64 x) (hy : Spec.InI64 y) :
    (SymScalar.binOp .sub l r).eval env = sv (x - y) := by
  have hc := evalBinOp_sub_eq .i64 true (sv x).bits (sv y).bits
  rw [decode_i64 hx, decode_i64 hy] at hc
  unfold SymScalar.eval
  rw [hl, hr]
  simp only [evalBinOpComp_eq, hc]

theorem lit_zero (env : SymEnv) : (litI 0).eval env = sv 0 := rfl
theorem lit_max (env : SymEnv) :
    (litI 9223372036854775807).eval env = sv 9223372036854775807 := rfl
theorem lit_min (env : SymEnv) :
    (litI 9223372036854775808).eval env = sv (-9223372036854775808) := rfl

/-- `RunsTo` from a symbolic tree whose every leaf returns `expected`. -/
theorem runs_of_tree {defId : DefId} {body : Body} {cuts : List SymCallCut} {tmpl : List SymVal}
    {t : SymPathTree} {expected : Val} {args : List Val} (env : SymEnv)
    (hBody : Trusted.MirSemantics.getElem? P.bodies defId = some body)
    (hAdm : BodyStaticAdmitted P body = true)
    (hEval : tmpl.map (SymVal.eval env) = args)
    (hValid : ValidEntryArgs body args)
    (hTree : symProgExecTree (entryProgForBody P defId) cuts 64 (symProgEntry defId body tmpl) =
      some t)
    (hHolds : SymTreeHolds (entryProgForBody P defId) env (fun r => r = expected) t) :
    Spec.RunsTo P defId args expected := by
  have h := symProgExecTree_entry_eq_behavior hBody hAdm env (by rw [hEval]; exact hValid)
    hTree hHolds
  rw [hEval] at h
  obtain ⟨_, hBeh, hND, hSat⟩ := h
  exact ⟨hSat _ rfl, hND, hBeh⟩

/-- The environment binding variable `i` to `args[i]`. -/
noncomputable def envOf : List Val → SymEnv
  | [], _ => .unit
  | x :: _, 0 => x
  | _ :: xs, i + 1 => envOf xs i

/-! ## `add` (body 0) -/

noncomputable def addTmpl : List SymVal := [.scalar (v 0), .scalar (v 1)]

noncomputable def addTree : SymPathTree :=
  .splitBool (.cmp .gt (v 1) (litI 0))
    (.splitBool (.cmp .lt (v 1) (litI 0))
      (.ret (.scalar (.binOp .add (v 0) (v 1))) [])
      (.splitBool (.cmp .lt (v 0) (.binOp .sub (litI 9223372036854775808) (v 1)))
        (.ret (.scalar (.binOp .add (v 0) (v 1))) [])
        (.ret (.conc (.scalar ⟨.i64, true, BitVec.ofNat 128 9223372036854775808⟩)) [])))
    (.splitBool (.cmp .gt (v 0) (.binOp .sub (litI 9223372036854775807) (v 1)))
      (.splitBool (.cmp .lt (v 1) (litI 0))
        (.ret (.scalar (.binOp .add (v 0) (v 1))) [])
        (.splitBool (.cmp .lt (v 0) (.binOp .sub (litI 9223372036854775808) (v 1)))
          (.ret (.scalar (.binOp .add (v 0) (v 1))) [])
          (.ret (.conc (.scalar ⟨.i64, true, BitVec.ofNat 128 9223372036854775808⟩)) [])))
      (.ret (.conc (.scalar ⟨.i64, true, BitVec.ofNat 128 9223372036854775807⟩)) []))

theorem add_tree :
    symProgExecTree (entryProgForBody P 0) [] 64 (symProgEntry 0 Captured.body_0 addTmpl) =
      some addTree := rfl

/-- Saturating addition on integers. -/
noncomputable def sat (a b : Int) : Int := max Spec.i64Min (min Spec.i64Max (a + b))

theorem sat_range (a b : Int) : Spec.InI64 (sat a b) := by
  unfold sat Spec.InI64 Spec.i64Min Spec.i64Max
  omega

/-- On every path `add` returns `sat`; on the `a + b` paths the sum is in
range, so nothing wraps. -/
theorem add_holds (env : SymEnv) :
    SymTreeHolds (entryProgForBody P 0) env
      (fun r => r = Spec.i64 (sat (valOf env 0) (valOf env 1))) addTree := by
  have hx := valOf_range env 0
  have hy := valOf_range env 1
  have e0 := var_eval env 0
  have e1 := var_eval env 1
  have r0 : Spec.InI64 0 := by rw [inI64_iff]; omega
  have rMax : Spec.InI64 9223372036854775807 := by rw [inI64_iff]; omega
  have rMin : Spec.InI64 (-9223372036854775808) := by rw [inI64_iff]; omega
  rw [inI64_iff] at hx hy
  generalize valOf env 0 = x at *
  generalize valOf env 1 = y at *
  have cPos : (SymBool.cmp .gt (v 1) (litI 0)).eval env = decide (y > 0) :=
    gt_eval e1 (lit_zero env) (by rw [inI64_iff]; omega) r0
  have cNeg : (SymBool.cmp .lt (v 1) (litI 0)).eval env = decide (y < 0) :=
    lt_eval e1 (lit_zero env) (by rw [inI64_iff]; omega) r0
  have cHi : y > 0 →
      (SymBool.cmp .gt (v 0) (.binOp .sub (litI 9223372036854775807) (v 1))).eval env =
        decide (x > 9223372036854775807 - y) := fun h =>
    gt_eval e0 (sub_eval (lit_max env) e1 rMax (by rw [inI64_iff]; omega))
      (by rw [inI64_iff]; omega) (by rw [inI64_iff]; omega)
  have cLo : y < 0 →
      (SymBool.cmp .lt (v 0) (.binOp .sub (litI 9223372036854775808) (v 1))).eval env =
        decide (x < -9223372036854775808 - y) := fun h =>
    lt_eval e0 (sub_eval (lit_min env) e1 rMin (by rw [inI64_iff]; omega))
      (by rw [inI64_iff]; omega) (by rw [inI64_iff]; omega)
  have leafAdd : (SymVal.scalar (.binOp .add (v 0) (v 1))).eval env = Spec.i64 (x + y) := by
    show Val.scalar ((SymScalar.binOp .add (v 0) (v 1)).eval env) = _
    rw [add_eval e0 e1 (by rw [inI64_iff]; omega) (by rw [inI64_iff]; omega)]
    rfl
  have leafMax :
      (SymVal.conc (.scalar ⟨.i64, true, BitVec.ofNat 128 9223372036854775807⟩)).eval env =
        Spec.i64 9223372036854775807 := rfl
  have leafMin :
      (SymVal.conc (.scalar ⟨.i64, true, BitVec.ofNat 128 9223372036854775808⟩)).eval env =
        Spec.i64 (-9223372036854775808) := rfl
  unfold sat Spec.i64Min Spec.i64Max
  dsimp only [SymTreeHolds, addTree]
  refine ⟨fun h1 => ⟨fun h2 => ⟨rfl, ?_⟩, fun h2 => ⟨fun h3 => ⟨rfl, ?_⟩, fun h3 => ⟨rfl, ?_⟩⟩⟩,
    fun h1 => ⟨fun h2 => ⟨fun h3 => ⟨rfl, ?_⟩, fun h3 => ⟨fun h4 => ⟨rfl, ?_⟩,
      fun h4 => ⟨rfl, ?_⟩⟩⟩, fun h2 => ⟨rfl, ?_⟩⟩⟩
  · -- b <= 0, b >= 0
    rw [cPos] at h1; rw [cNeg] at h2
    have := of_decide_eq_false h1; have := of_decide_eq_false h2
    rw [leafAdd]; exact congrArg Spec.i64 (by omega)
  · -- b < 0, a >= MIN - b
    rw [cPos] at h1; rw [cNeg] at h2
    have := of_decide_eq_false h1; have hn := of_decide_eq_true h2
    rw [cLo hn] at h3; have := of_decide_eq_false h3
    rw [leafAdd]; exact congrArg Spec.i64 (by omega)
  · -- b < 0, a < MIN - b: saturates at MIN
    rw [cPos] at h1; rw [cNeg] at h2
    have := of_decide_eq_false h1; have hn := of_decide_eq_true h2
    rw [cLo hn] at h3; have := of_decide_eq_true h3
    rw [leafMin]; exact congrArg Spec.i64 (by omega)
  · -- b > 0, a <= MAX - b
    rw [cPos] at h1; have hp := of_decide_eq_true h1
    rw [cHi hp] at h2; have := of_decide_eq_false h2
    rw [cNeg] at h3; have := of_decide_eq_false h3
    rw [leafAdd]; exact congrArg Spec.i64 (by omega)
  · -- b > 0 and b < 0: unreachable
    rw [cPos] at h1; have hp := of_decide_eq_true h1
    rw [cNeg] at h3; have := of_decide_eq_true h3
    omega
  · -- b > 0 and b < 0: unreachable
    rw [cPos] at h1; have hp := of_decide_eq_true h1
    rw [cNeg] at h3; have := of_decide_eq_true h3
    omega
  · -- b > 0, a > MAX - b: saturates at MAX
    rw [cPos] at h1; have hp := of_decide_eq_true h1
    rw [cHi hp] at h2; have := of_decide_eq_true h2
    rw [leafMax]; exact congrArg Spec.i64 (by omega)

theorem add_runs {a b : Int} (ha : Spec.InI64 a) (hb : Spec.InI64 b) :
    Spec.RunsTo P 0 [Spec.i64 a, Spec.i64 b] (Spec.i64 (sat a b)) := by
  let env := envOf [Spec.i64 a, Spec.i64 b]
  have v0 : valOf env 0 = a := valOf_i64 rfl ha
  have v1 : valOf env 1 = b := valOf_i64 rfl hb
  have hEval : addTmpl.map (SymVal.eval env) = [Spec.i64 a, Spec.i64 b] := by
    show [(SymVal.scalar (v 0)).eval env, (SymVal.scalar (v 1)).eval env] = _
    rw [var_val, var_val, v0, v1]
  have hValid : ValidEntryArgs Captured.body_0 [Spec.i64 a, Spec.i64 b] :=
    checkArgsMatch_cons_iff.mpr ⟨_, _, rfl, checkVal_i64 a,
      checkArgsMatch_cons_iff.mpr ⟨_, _, rfl, checkVal_i64 b, checkArgsMatch_nil_iff.mpr rfl⟩⟩
  have hHolds := add_holds env
  rw [v0, v1] at hHolds
  exact runs_of_tree env rfl rfl hEval hValid add_tree hHolds

/-! ## `clamp` (body 1) -/

noncomputable def clampTmpl : List SymVal := [.scalar (v 0), .scalar (v 1), .scalar (v 2)]

noncomputable def clampTree : SymPathTree :=
  .splitBool (.cmp .lt (v 0) (v 1))
    (.splitBool (.cmp .gt (v 0) (v 2))
      (.ret (.scalar (v 0)) [])
      (.ret (.scalar (v 2)) []))
    (.ret (.scalar (v 1)) [])

theorem clamp_tree :
    symProgExecTree (entryProgForBody P 1) [] 64 (symProgEntry 1 Captured.body_1 clampTmpl) =
      some clampTree := rfl

/-- What `clamp` returns for any bounds, including `lo > hi`. -/
def clampModel (x lo hi : Int) : Int := if x < lo then lo else if x > hi then hi else x

theorem clampModel_eq {x lo hi : Int} (h : lo ≤ hi) : clampModel x lo hi = max lo (min hi x) := by
  unfold clampModel
  split
  · omega
  · split <;> omega

theorem clampModel_range {x lo hi : Int} (hx : Spec.InI64 x) (hlo : Spec.InI64 lo)
    (hhi : Spec.InI64 hi) : Spec.InI64 (clampModel x lo hi) := by
  unfold clampModel
  split
  · exact hlo
  · split
    · exact hhi
    · exact hx

theorem clamp_holds (env : SymEnv) :
    SymTreeHolds (entryProgForBody P 1) env
      (fun r => r = Spec.i64 (clampModel (valOf env 0) (valOf env 1) (valOf env 2)))
      clampTree := by
  have c1 : (SymBool.cmp .lt (v 0) (v 1)).eval env = decide (valOf env 0 < valOf env 1) :=
    lt_eval (var_eval env 0) (var_eval env 1) (valOf_range env 0) (valOf_range env 1)
  have c2 : (SymBool.cmp .gt (v 0) (v 2)).eval env = decide (valOf env 0 > valOf env 2) :=
    gt_eval (var_eval env 0) (var_eval env 2) (valOf_range env 0) (valOf_range env 2)
  have l0 := var_val env 0
  have l1 := var_val env 1
  have l2 := var_val env 2
  dsimp only [SymTreeHolds, clampTree]
  refine ⟨fun h1 => ⟨fun h2 => ⟨rfl, ?_⟩, fun h2 => ⟨rfl, ?_⟩⟩, fun h1 => ⟨rfl, ?_⟩⟩
  · rw [c1] at h1; rw [c2] at h2
    rw [l0]
    simp only [clampModel, of_decide_eq_false h1, of_decide_eq_false h2, ↓reduceIte]
  · rw [c1] at h1; rw [c2] at h2
    rw [l2]
    simp only [clampModel, of_decide_eq_false h1, of_decide_eq_true h2, ↓reduceIte]
  · rw [c1] at h1
    rw [l1]
    simp only [clampModel, of_decide_eq_true h1, ↓reduceIte]

theorem clamp_runs {x lo hi : Int} (hx : Spec.InI64 x) (hlo : Spec.InI64 lo)
    (hhi : Spec.InI64 hi) :
    Spec.RunsTo P 1 [Spec.i64 x, Spec.i64 lo, Spec.i64 hi] (Spec.i64 (clampModel x lo hi)) := by
  let env := envOf [Spec.i64 x, Spec.i64 lo, Spec.i64 hi]
  have v0 : valOf env 0 = x := valOf_i64 rfl hx
  have v1 : valOf env 1 = lo := valOf_i64 rfl hlo
  have v2 : valOf env 2 = hi := valOf_i64 rfl hhi
  have hEval : clampTmpl.map (SymVal.eval env) = [Spec.i64 x, Spec.i64 lo, Spec.i64 hi] := by
    show [(SymVal.scalar (v 0)).eval env, (SymVal.scalar (v 1)).eval env,
      (SymVal.scalar (v 2)).eval env] = _
    rw [var_val, var_val, var_val, v0, v1, v2]
  have hValid : ValidEntryArgs Captured.body_1 [Spec.i64 x, Spec.i64 lo, Spec.i64 hi] :=
    checkArgsMatch_cons_iff.mpr ⟨_, _, rfl, checkVal_i64 x,
      checkArgsMatch_cons_iff.mpr ⟨_, _, rfl, checkVal_i64 lo,
        checkArgsMatch_cons_iff.mpr ⟨_, _, rfl, checkVal_i64 hi,
          checkArgsMatch_nil_iff.mpr rfl⟩⟩⟩
  have hHolds := clamp_holds env
  rw [v0, v1, v2] at hHolds
  exact runs_of_tree env rfl rfl hEval hValid clamp_tree hHolds

/-! ## `step` (body 2) -/

noncomputable def stepTmpl : List SymVal :=
  [.scalar (v 0), .scalar (v 1), .scalar (v 2), .scalar (v 3)]

/-- The calls to `add` and `clamp` return fresh variables 10 and 11; the tree
then obliges us to show that those really are what the calls return. -/
noncomputable def stepCuts : List SymCallCut :=
  [⟨0, fun _ => some (.scalar (v 10), [])⟩, ⟨1, fun _ => some (.scalar (v 11), [])⟩]

noncomputable def stepTree : SymPathTree :=
  .callCut 0 [.scalar (v 0), .scalar (v 1)] (.scalar (v 10))
    (.callCut 1 [.scalar (v 10), .scalar (v 2), .scalar (v 3)] (.scalar (v 11))
      (.ret (.scalar (v 11)) []))

theorem step_tree :
    symProgExecTree (entryProgForBody P 2) stepCuts 64 (symProgEntry 2 Captured.body_2 stepTmpl) =
      some stepTree := rfl

/-- What `step` returns for any bounds. -/
noncomputable def stepModel (c d lo hi : Int) : Int := clampModel (sat c d) lo hi

theorem stepModel_eq {c d lo hi : Int} (hlo : Spec.InI64 lo) (hhi : Spec.InI64 hi)
    (h : lo ≤ hi) : stepModel c d lo hi = max lo (min hi (c + d)) := by
  unfold stepModel
  rw [clampModel_eq h]
  unfold sat Spec.i64Min Spec.i64Max
  unfold Spec.InI64 Spec.i64Min Spec.i64Max at hlo hhi
  omega

theorem step_runs {c d lo hi : Int} (hc : Spec.InI64 c) (hd : Spec.InI64 d)
    (hlo : Spec.InI64 lo) (hhi : Spec.InI64 hi) :
    Spec.RunsTo P 2 [Spec.i64 c, Spec.i64 d, Spec.i64 lo, Spec.i64 hi]
      (Spec.i64 (stepModel c d lo hi)) := by
  let args := [Spec.i64 c, Spec.i64 d, Spec.i64 lo, Spec.i64 hi]
  let env : SymEnv := fun i =>
    if i = 10 then Spec.i64 (sat c d)
    else if i = 11 then Spec.i64 (stepModel c d lo hi)
    else envOf args i
  have v0 : valOf env 0 = c := valOf_i64 rfl hc
  have v1 : valOf env 1 = d := valOf_i64 rfl hd
  have v2 : valOf env 2 = lo := valOf_i64 rfl hlo
  have v3 : valOf env 3 = hi := valOf_i64 rfl hhi
  have v10 : valOf env 10 = sat c d := valOf_i64 rfl (sat_range c d)
  have v11 : valOf env 11 = stepModel c d lo hi :=
    valOf_i64 rfl (clampModel_range (sat_range c d) hlo hhi)
  have hEval : stepTmpl.map (SymVal.eval env) = args := by
    show [(SymVal.scalar (v 0)).eval env, (SymVal.scalar (v 1)).eval env,
      (SymVal.scalar (v 2)).eval env, (SymVal.scalar (v 3)).eval env] = _
    rw [var_val, var_val, var_val, var_val, v0, v1, v2, v3]
  have hValid : ValidEntryArgs Captured.body_2 args :=
    checkArgsMatch_cons_iff.mpr ⟨_, _, rfl, checkVal_i64 c,
      checkArgsMatch_cons_iff.mpr ⟨_, _, rfl, checkVal_i64 d,
        checkArgsMatch_cons_iff.mpr ⟨_, _, rfl, checkVal_i64 lo,
          checkArgsMatch_cons_iff.mpr ⟨_, _, rfl, checkVal_i64 hi,
            checkArgsMatch_nil_iff.mpr rfl⟩⟩⟩⟩
  have hHolds : SymTreeHolds (entryProgForBody P 2) env
      (fun r => r = Spec.i64 (stepModel c d lo hi)) stepTree := by
    dsimp only [SymTreeHolds, stepTree, List.map]
    rw [var_val, var_val, var_val, var_val, var_val, var_val, v0, v1, v2, v3, v10, v11]
    exact ⟨(add_runs hc hd).2.2, (clamp_runs (sat_range c d) hlo hhi).2.2, rfl, rfl⟩
  exact runs_of_tree env rfl rfl hEval hValid step_tree hHolds

/-! ## The crate theorem -/

theorem add_spec : Spec.addSpec P :=
  ⟨0, Captured.body_0, rfl, by decide, fun _ _ ha hb => add_runs ha hb⟩

theorem clamp_spec : Spec.clampSpec P :=
  ⟨1, Captured.body_1, rfl, by decide, fun _ _ _ hx hlo hhi =>
    ⟨_, clamp_runs hx hlo hhi, clampModel_eq⟩⟩

theorem step_spec : Spec.stepSpec P :=
  ⟨2, Captured.body_2, rfl, by decide, fun _ _ _ _ hc hd hlo hhi =>
    ⟨_, step_runs hc hd hlo hhi, stepModel_eq hlo hhi⟩⟩

/-- No input makes `add` fault. -/
theorem add_verified : BodyVerified P 0 Captured.body_0 (fun _ => True) := by
  refine ⟨rfl, rfl, fun args hValid _ => ?_⟩
  obtain ⟨x0, r0, rfl, c0, h0⟩ := checkArgsMatch_cons_iff.mp hValid
  obtain ⟨x1, r1, rfl, c1, h1⟩ := checkArgsMatch_cons_iff.mp h0
  cases checkArgsMatch_nil_iff.mp h1
  obtain ⟨a, ha, rfl⟩ := i64_of_checkVal c0
  obtain ⟨b, hb, rfl⟩ := i64_of_checkVal c1
  exact (add_runs ha hb).1.1

/-- No input makes `clamp` fault. -/
theorem clamp_verified : BodyVerified P 1 Captured.body_1 (fun _ => True) := by
  refine ⟨rfl, rfl, fun args hValid _ => ?_⟩
  obtain ⟨x0, r0, rfl, c0, h0⟩ := checkArgsMatch_cons_iff.mp hValid
  obtain ⟨x1, r1, rfl, c1, h1⟩ := checkArgsMatch_cons_iff.mp h0
  obtain ⟨x2, r2, rfl, c2, h2⟩ := checkArgsMatch_cons_iff.mp h1
  cases checkArgsMatch_nil_iff.mp h2
  obtain ⟨x, hx, rfl⟩ := i64_of_checkVal c0
  obtain ⟨lo, hlo, rfl⟩ := i64_of_checkVal c1
  obtain ⟨hi, hhi, rfl⟩ := i64_of_checkVal c2
  exact (clamp_runs hx hlo hhi).1.1

/-- No input makes `step` fault. -/
theorem step_verified : BodyVerified P 2 Captured.body_2 (fun _ => True) := by
  refine ⟨rfl, rfl, fun args hValid _ => ?_⟩
  obtain ⟨x0, r0, rfl, c0, h0⟩ := checkArgsMatch_cons_iff.mp hValid
  obtain ⟨x1, r1, rfl, c1, h1⟩ := checkArgsMatch_cons_iff.mp h0
  obtain ⟨x2, r2, rfl, c2, h2⟩ := checkArgsMatch_cons_iff.mp h1
  obtain ⟨x3, r3, rfl, c3, h3⟩ := checkArgsMatch_cons_iff.mp h2
  cases checkArgsMatch_nil_iff.mp h3
  obtain ⟨c, hc, rfl⟩ := i64_of_checkVal c0
  obtain ⟨d, hd, rfl⟩ := i64_of_checkVal c1
  obtain ⟨lo, hlo, rfl⟩ := i64_of_checkVal c2
  obtain ⟨hi, hhi, rfl⟩ := i64_of_checkVal c3
  exact (step_runs hc hd hlo hhi).1.1

public theorem verify : Expected.claim := by
  refine ⟨rfl, rfl, rfl, rfl, rfl, rfl, ?_, add_spec, clamp_spec, step_spec⟩
  intro id body found
  match id, found with
  | 0, found => cases (Option.some.inj found : Captured.body_0 = body); exact add_verified
  | 1, found => cases (Option.some.inj found : Captured.body_1 = body); exact clamp_verified
  | 2, found => cases (Option.some.inj found : Captured.body_2 = body); exact step_verified
  | _ + 3, found => cases found

end Proof
