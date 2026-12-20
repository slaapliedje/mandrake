use super::*;

impl MapActions {
    pub(super) fn goal_action(
        &mut self,
        i: usize,
        ctx: &mut MapActionContext,
    ) -> Result<u32, Unmodelled> {
        let Some(team) = self.indexed(i, b"team", TYPE_INTEGER, 0) else {
            return Ok(0);
        };
        let Some(poly) = self.find(i, 0, b"poly", Some(TYPE_POINT)) else {
            return Ok(0);
        };
        let points: Vec<(i32, i32)> = poly
            .values
            .as_chunks::<2>()
            .0
            .iter()
            .take(poly.count.max(0) as usize)
            .map(|c| (c[0], c[1]))
            .collect();
        ctx.world.flag_data.new_goal(team, &points);
        Ok(0)
    }
}
