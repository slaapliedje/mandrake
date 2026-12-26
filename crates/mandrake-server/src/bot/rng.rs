#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotRng {
    state: u64,
}

impl BotRng {
    pub fn new(game_seed: u32, bot_net_id: u8) -> Self {
        let raw = ((u64::from(game_seed) << 8) | u64::from(bot_net_id)) ^ 0x9e37_79b9_7f4a_7c15;
        let mixed = splitmix64(raw);
        Self {
            state: if mixed == 0 {
                0xd1b5_4a32_d192_ed03
            } else {
                mixed
            },
        }
    }

    pub fn state(&self) -> u64 {
        self.state
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        splitmix64(self.state)
    }

    pub fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    pub fn next_range(&mut self, min: i32, max: i32) -> i32 {
        if min >= max {
            return min;
        }
        let span = i64::from(max) - i64::from(min);
        let sample = i64::from(self.next_u32());
        min + ((sample * span) >> 32) as i32
    }
}

fn splitmix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}
