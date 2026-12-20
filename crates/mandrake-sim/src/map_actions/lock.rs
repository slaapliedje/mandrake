use super::*;

const MAX_LOCK_KEYS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockState {
    pub keys: Vec<i16>,
    pub acti: Vec<i16>,
    pub deac: Vec<i16>,
    pub key_states: [i16; MAX_LOCK_KEYS],
    pub last_count: i16,
    pub reqs: bool,
}

fn count_tag(count: i16) -> [u8; 4] {
    let digits = count.to_string().into_bytes();
    let n = digits.len().min(4);
    let mut name = *b"____";
    name[4 - n..].copy_from_slice(&digits[..n]);
    name
}

impl MapActions {
    pub(super) fn lock_action(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        let mut state = match self.lock_sta.get(&i) {
            Some(s) => s.clone(),
            None => match self.lock_initial(i) {
                Some(s) => s,
                None => return Ok(0),
            },
        };
        let key_count = state.keys.len();
        let before: Vec<i16> = state.key_states[..key_count].to_vec();
        let mut count: i16 = 0;
        for k in 0..key_count {
            state.key_states[k] = 0;
            if let Some(j) = self.index_of(i32::from(state.keys[k]))
                && self.trigger(j, ctx)? & 2 != 0
            {
                state.key_states[k] = 1;
                count += 1;
            }
        }
        for (k, &was) in before.iter().enumerate() {
            let now = state.key_states[k];
            if now == was {
                continue;
            }
            let list = if now != 0 { &state.acti } else { &state.deac };
            if list.is_empty() {
                continue;
            }
            let id = list[k];
            if id == -1 {
                continue;
            }
            if let Some(j) = self.index_of(i32::from(id)) {
                self.trigger(j, ctx)?;
            }
        }
        if state.last_count != count {
            let name = count_tag(count);
            let inhibition = self.indexed(i, &name, TYPE_ACTIONS, 1);
            let transition = self.indexed(i, &name, TYPE_ACTIONS, 0);
            let mut go = true;
            if let Some(j) = inhibition.and_then(|id| self.index_of(id))
                && self.trigger(j, ctx)? & 2 != 0
            {
                go = false;
            }
            if go && let Some(j) = transition.and_then(|id| self.index_of(id)) {
                self.trigger(j, ctx)?;
                state.last_count = count;
            }
        }
        self.lock_sta.insert(i, state);
        Ok(0)
    }

    fn lock_initial(&self, i: usize) -> Option<LockState> {
        let keys: Vec<i16> = self
            .combined(i, b"keys", TYPE_ACTIONS, MAX_LOCK_KEYS)
            .into_iter()
            .map(|v| v as i16)
            .collect();
        if keys.is_empty() {
            return None;
        }
        let acti: Vec<i16> = self
            .combined(i, b"acti", TYPE_ACTIONS, MAX_LOCK_KEYS)
            .into_iter()
            .map(|v| v as i16)
            .collect();
        let deac: Vec<i16> = self
            .combined(i, b"deac", TYPE_ACTIONS, MAX_LOCK_KEYS)
            .into_iter()
            .map(|v| v as i16)
            .collect();
        if (!acti.is_empty() || !deac.is_empty())
            && (deac.len() != keys.len() || acti.len() != keys.len())
        {
            return None;
        }
        let reqs = self.find(i, ITER_EMPTY, b"reqs", Some(TYPE_FLAG)).is_some();
        Some(LockState {
            keys,
            acti,
            deac,
            key_states: [0; MAX_LOCK_KEYS],
            last_count: -1,
            reqs,
        })
    }
}
