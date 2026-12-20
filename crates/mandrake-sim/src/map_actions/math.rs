use super::*;

struct OperandParams {
    int_name: &'static [u8; 4],
    fix_name: &'static [u8; 4],
    act_name: &'static [u8; 4],
    fld_name: &'static [u8; 4],
    neg_name: &'static [u8; 4],
    not_name: &'static [u8; 4],
}

const LEFT_OPERAND: OperandParams = OperandParams {
    int_name: b"lint",
    fix_name: b"lfix",
    act_name: b"lact",
    fld_name: b"lfld",
    neg_name: b"lneg",
    not_name: b"lnot",
};

const RIGHT_OPERAND: OperandParams = OperandParams {
    int_name: b"rint",
    fix_name: b"rfix",
    act_name: b"ract",
    fld_name: b"rfld",
    neg_name: b"rneg",
    not_name: b"rnot",
};

impl MapActions {
    fn read_math_operand(&self, i: usize, p: &OperandParams) -> i64 {
        let mut val = if let Some(v) = self.indexed(i, p.int_name, TYPE_INTEGER, 0) {
            i64::from(v) << 32
        } else if let Some(v) = self.indexed(i, p.fix_name, TYPE_FIXED, 0) {
            i64::from(v) << 16
        } else {
            self.read_math_action_operand(i, p.act_name, p.fld_name)
        };
        if self.flag(i, p.not_name) {
            val = if val == 0 { 1i64 << 32 } else { 0 };
        }
        if self.flag(i, p.neg_name) {
            val = val.wrapping_neg();
        }
        val
    }

    fn read_math_action_operand(&self, i: usize, act_name: &[u8; 4], fld_name: &[u8; 4]) -> i64 {
        let Some(raw_act) = self.indexed(i, act_name, TYPE_ACTIONS, 0) else {
            return 0;
        };
        let act_id = raw_act as i16;
        if act_id == -1 {
            return 0;
        }
        let Some(target) = self.index_of(i32::from(act_id)) else {
            return 0;
        };
        let Some(raw_field) = self.indexed(i, fld_name, TAG_NAME, 0) else {
            return 0;
        };
        if raw_field == -1 {
            return 0;
        }
        let field_bytes = (raw_field as u32).to_be_bytes();
        let target_is_fixed = self
            .find(target, ITER_NO_LINKS | ITER_EMPTY, &field_bytes, None)
            .is_some_and(|param| param.kind == TYPE_FIXED);
        if target_is_fixed {
            if let Some(v) = self.indexed(target, &field_bytes, TYPE_FIXED, 0) {
                return i64::from(v) << 16;
            }
        } else if let Some(v) = self.indexed(target, &field_bytes, TYPE_INTEGER, 0) {
            return i64::from(v) << 32;
        }

        // The original engine falls back to iterating non-empty matching parameters on the target
        // action and summing values read from the math action at each parameter's count index.
        let mut sum = 0i64;
        for r in self.iterate(target, 0, Some(raw_field as u32), None) {
            let param = self.param(r);
            let idx = param.count.max(0) as usize;
            match param.kind {
                TYPE_INTEGER => {
                    if let Some(v) = self.indexed(i, &field_bytes, TYPE_INTEGER, idx) {
                        sum = sum.wrapping_add(i64::from(v) << 32);
                    }
                }
                TYPE_FIXED => {
                    if let Some(v) = self.indexed(i, &field_bytes, TYPE_FIXED, idx) {
                        sum = sum.wrapping_add(i64::from(v) << 16);
                    }
                }
                _ => {}
            }
        }
        sum
    }

    pub(super) fn math_action(&mut self, i: usize) -> Result<u32, Unmodelled> {
        let l = self.read_math_operand(i, &LEFT_OPERAND);
        let r = self.read_math_operand(i, &RIGHT_OPERAND);

        let mut out = if self.flag(i, b"+___") {
            l.wrapping_add(r)
        } else if self.flag(i, b"-___") {
            l.wrapping_sub(r)
        } else if self.flag(i, b"*___") {
            ((i128::from(l) * i128::from(r)) >> 32) as i64
        } else if self.flag(i, b"div_") {
            if r == 0 {
                return Ok(0);
            }
            // The original engine performs signed integer division on the scaled 32.32 operands and
            // stores the truncated integer quotient with zero fractional part.
            l.wrapping_div(r).wrapping_shl(32)
        } else if self.flag(i, b"%___") {
            let r_int = (r >> 32) as i32;
            if r_int == 0 {
                return Ok(0);
            }
            let l_int = (l >> 32) as i32;
            i64::from(l_int.wrapping_rem(r_int)) << 32
        } else if self.flag(i, b"<___") {
            if l < r { 1i64 << 32 } else { 0 }
        } else if self.flag(i, b"<=__") {
            if l <= r { 1i64 << 32 } else { 0 }
        } else if self.flag(i, b">___") {
            if l > r { 1i64 << 32 } else { 0 }
        } else if self.flag(i, b">=__") {
            if l >= r { 1i64 << 32 } else { 0 }
        } else if self.flag(i, b"==__") {
            if l == r { 1i64 << 32 } else { 0 }
        } else if self.flag(i, b"!=__") {
            if l != r { 1i64 << 32 } else { 0 }
        } else if self.flag(i, b"and_") {
            if l != 0 && r != 0 { 1i64 << 32 } else { 0 }
        } else if self.flag(i, b"or__") {
            if l != 0 || r != 0 { 1i64 << 32 } else { 0 }
        } else if self.flag(i, b"xor_") {
            if (l != 0) ^ (r != 0) { 1i64 << 32 } else { 0 }
        } else {
            l
        };

        if self.flag(i, b"onot") {
            out = if out == 0 { 1i64 << 32 } else { 0 };
        }
        if self.flag(i, b"oneg") {
            out = out.wrapping_neg();
        }

        let int_val = (out >> 32) as i32;
        let fix_val = (out >> 16) as i32;

        let refx_as_int = self
            .find(i, ITER_NO_LINKS | ITER_EMPTY, b"refx", None)
            .is_some_and(|param| param.kind != TYPE_FIXED);
        if refx_as_int {
            self.set_param(i, b"refx", TYPE_INTEGER, vec![int_val]);
        } else {
            self.set_param(i, b"refx", TYPE_FIXED, vec![fix_val]);
        }

        let resu_as_fixed = self
            .find(i, ITER_NO_LINKS | ITER_EMPTY, b"resu", None)
            .is_some_and(|param| param.kind == TYPE_FIXED);
        if resu_as_fixed {
            self.set_param(i, b"resu", TYPE_FIXED, vec![fix_val]);
        } else {
            self.set_param(i, b"resu", TYPE_INTEGER, vec![int_val]);
        }

        if let Some(raw_dest) = self.indexed(i, b"dact", TYPE_ACTIONS, 0) {
            let dest_id = raw_dest as i16;
            if dest_id != -1
                && let Some(dest) = self.index_of(i32::from(dest_id))
                && let Some(raw_field) = self.indexed(i, b"dfld", TAG_NAME, 0)
                && raw_field != -1
            {
                let field_bytes = (raw_field as u32).to_be_bytes();
                let mut as_fixed = self.flag(i, b"fixd");
                if let Some(existing) =
                    self.find(dest, ITER_NO_LINKS | ITER_EMPTY, &field_bytes, None)
                {
                    as_fixed = existing.kind == TYPE_FIXED;
                }
                if as_fixed {
                    self.set_param(dest, &field_bytes, TYPE_FIXED, vec![fix_val]);
                } else {
                    self.set_param(dest, &field_bytes, TYPE_INTEGER, vec![int_val]);
                }
            }
        }

        Ok(if out != 0 { 2 } else { 0 })
    }
}
