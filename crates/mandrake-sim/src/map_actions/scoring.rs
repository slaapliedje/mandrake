use super::*;

impl MapActions {
    pub(super) fn custom_scoring_action(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        match ctx.world.game_type {
            10..=12 => {}
            13 => ctx.world.statistics.use_custom_scoring(),
            _ => return Ok(0),
        }
        let Some(team_param) = self.find(i, 0, b"team", Some(TYPE_INTEGER)) else {
            return Ok(2);
        };
        let team_count = ctx.world.players.teams.len();
        if ctx.world.statistics.team_scores.len() < team_count {
            ctx.world
                .statistics
                .team_scores
                .resize(team_count, crate::statistics::TeamScore::default());
        }
        let mut seen = [false; 16];
        let mut teams = Vec::new();
        for &raw in team_param
            .values
            .iter()
            .take(team_param.count.max(0) as usize)
        {
            if (0..16).contains(&raw) {
                let idx = raw as usize;
                if !seen[idx] && teams.len() < 16 && idx < team_count {
                    seen[idx] = true;
                    teams.push(idx);
                }
            }
        }
        if teams.is_empty() {
            return Ok(2);
        }
        if let Some(points) = self.indexed(i, b"sets", TYPE_INTEGER, 0) {
            for &t in &teams {
                ctx.world
                    .statistics
                    .set_points(t as i16, points as i16, ctx.time);
            }
        }
        if let Some(delta) = self.indexed(i, b"adds", TYPE_INTEGER, 0) {
            for &t in &teams {
                ctx.world
                    .statistics
                    .score_points(t as i16, delta as i16, ctx.time);
            }
        }
        if let Some((a, p)) = self.find_ref(i, ITER_EMPTY, b"scor", Some(TYPE_INTEGER)) {
            let scores: Vec<i32> = teams
                .iter()
                .map(|&t| i32::from(ctx.world.statistics.team_scores[t].score))
                .collect();
            let param = &mut self.actions[a].parameters[p];
            param.count = scores.len() as i16;
            param.values = scores;
        }
        Ok(2)
    }
}
