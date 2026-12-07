use std::collections::{HashMap, HashSet};

use mandrake_common::game_options;
use mandrake_rec::m3::M3PlayerInfo;
use mandrake_tag::map_action::MeshMapActions;

use super::{
    M3_HOST_OBSERVER, M3FlagState, M3GameType, M3MultiplayerState, M3PlayerRuntime, M3TeamRuntime,
    SITE_MP_TEAM_ASSIGN, SITE_MP_TEAM_SHUFFLE,
};
use crate::data::M3Data;
use crate::rng::M3Rng;

fn reserved_teams(actions: &MeshMapActions, game_type: i16) -> u32 {
    let mut mask = 0u32;
    let prta = u32::from_be_bytes(*b"prta");
    for a in actions
        .actions
        .iter()
        .filter(|a| a.identifier != 0 && a.tag == prta)
    {
        for p in &a.parameters {
            if p.kind != 5
                || p.count <= 1
                || p.values.first().copied() != Some(i32::from(game_type))
            {
                continue;
            }
            for &t in p.values.iter().take(p.count as usize).skip(1) {
                if (0..16).contains(&t) {
                    mask |= 1u32 << (t as u32);
                }
            }
        }
    }
    mask
}

pub(crate) fn canonicalize_follow(follow: &mut [i32]) {
    let n = follow.len();
    if n == 0 {
        return;
    }
    let orig = follow.to_vec();
    let mut root_of = vec![-1i32; n];
    for start in 0..n {
        if orig[start] < 0 || orig[start] as usize >= n {
            root_of[start] = -1;
            continue;
        }
        let mut visited = Vec::new();
        let mut cur = start;
        let root = loop {
            if let Some(pos) = visited.iter().position(|&v| v == cur) {
                break *visited[pos..].iter().min().unwrap_or(&cur);
            }
            visited.push(cur);
            let next = orig[cur];
            if next < 0 || next as usize >= n {
                break cur;
            }
            let next_u = next as usize;
            if next_u == cur {
                break cur;
            }
            cur = next_u;
        };
        root_of[start] = root as i32;
    }
    follow.copy_from_slice(&root_of);
    for i in 0..n {
        if let Ok(r) = usize::try_from(follow[i])
            && r < n
        {
            follow[r] = r as i32;
        }
    }
}

fn shuffle_teams(follow: &mut [i32], limit: usize, rng: &mut M3Rng) {
    let n = follow.len();
    if n == 0 || limit == 0 {
        return;
    }
    let followers = loop {
        let mut followers = [0usize; 16];
        let mut alone = Vec::with_capacity(n);
        let mut captains = 0usize;
        let mut teams = 0usize;
        for (i, &f) in follow.iter().enumerate() {
            if f == i as i32 {
                captains += 1;
                teams += 1;
                followers[i] += 1;
            } else if f == -1 {
                teams += 1;
                alone.push(i);
            } else if let Ok(ci) = usize::try_from(f)
                && ci < followers.len()
            {
                followers[ci] += 1;
            }
        }

        while captains > limit {
            let mut smallest: Option<(usize, usize)> = None;
            for (k, &c) in followers.iter().enumerate().take(n) {
                if c > 0 && c < 16 && smallest.is_none_or(|(best_c, _)| c < best_c) {
                    smallest = Some((c, k));
                }
            }
            let Some((_, k)) = smallest else {
                captains = captains.saturating_sub(1);
                continue;
            };
            for (p, f) in follow.iter_mut().enumerate() {
                if *f == k as i32 {
                    *f = -1;
                    alone.push(p);
                }
            }
            captains -= 1;
            followers[k] = 0;
        }

        if teams <= limit {
            break followers;
        }

        if captains < limit {
            if alone.is_empty() {
                break followers;
            }
            let pick = usize::from(rng.draw(SITE_MP_TEAM_SHUFFLE)) % alone.len();
            let p = alone[pick];
            follow[p] = p as i32;
        } else {
            let mut fewest = usize::MAX;
            let mut smallest_caps = Vec::with_capacity(n);
            for (i, &f) in follow.iter().enumerate() {
                if f == i as i32 && followers[i] <= fewest {
                    if followers[i] < fewest {
                        fewest = followers[i];
                        smallest_caps.clear();
                    }
                    smallest_caps.push(i);
                }
            }
            if alone.is_empty() || smallest_caps.is_empty() {
                break followers;
            }
            let p_pick = usize::from(rng.draw(SITE_MP_TEAM_SHUFFLE)) % alone.len();
            let p = alone[p_pick];
            let c_pick = usize::from(rng.draw(SITE_MP_TEAM_SHUFFLE)) % smallest_caps.len();
            follow[p] = smallest_caps[c_pick] as i32;
        }
    };

    for (i, f) in follow.iter_mut().enumerate() {
        if *f == i as i32 && followers[i] < 2 {
            *f = -1;
        }
    }
}

struct TeamAssignConfig {
    allow_teams: bool,
    starting_slots: usize,
    reserved_mask: u32,
    max_teams: usize,
}

fn assign_human_teams(
    players: &mut [M3PlayerRuntime],
    teams: &mut [M3TeamRuntime],
    active_humans: &[usize],
    cfg: TeamAssignConfig,
    rng: &mut M3Rng,
) {
    let mut follow = vec![-1i32; active_humans.len()];
    if cfg.allow_teams {
        for (ai, &pi) in active_humans.iter().enumerate() {
            let cap_net = players[pi].captain;
            if cap_net != -1
                && let Some(cap_ai) = active_humans
                    .iter()
                    .position(|&other_pi| players[other_pi].net_id == cap_net)
            {
                follow[ai] = cap_ai as i32;
            }
        }
    }

    canonicalize_follow(&mut follow);

    if cfg.max_teams > 0 {
        shuffle_teams(&mut follow, cfg.max_teams, rng);
    }

    for (ai, &f) in follow.iter().enumerate() {
        let pi = active_humans[ai];
        if f != -1 && f != ai as i32 {
            players[pi].team = -1;
            continue;
        }
        let requested = players[pi].team;
        let mut start = if requested >= 0
            && (requested as usize) < cfg.starting_slots
            && (cfg.reserved_mask & (1u32 << (requested as u32))) == 0
        {
            requested as usize
        } else if cfg.starting_slots > 0 {
            usize::from(rng.draw(SITE_MP_TEAM_ASSIGN)) % cfg.starting_slots
        } else {
            0
        };
        players[pi].team = -1;
        if cfg.starting_slots > 0 {
            let origin = start;
            loop {
                let is_reserved = (cfg.reserved_mask & (1u32 << (start as u32))) != 0;
                if !is_reserved && !teams[start].occupied {
                    teams[start].occupied = true;
                    teams[start].captain_player = pi as i16;
                    teams[start].initial_players = 1;
                    teams[start].active_players = 1;
                    players[pi].team = start as i16;
                    break;
                }
                start = (start + 1) % cfg.starting_slots;
                if start == origin {
                    break;
                }
            }
        }
    }

    for (ai, &f) in follow.iter().enumerate() {
        let pi = active_humans[ai];
        if players[pi].team == -1
            && f >= 0
            && let Some(&cap_pi) = active_humans.get(f as usize)
        {
            let t = players[cap_pi].team;
            players[pi].team = t;
            if let Ok(ti) = usize::try_from(t)
                && let Some(team_rec) = teams.get_mut(ti)
            {
                team_rec.initial_players = team_rec.initial_players.saturating_add(1);
                team_rec.active_players = team_rec.active_players.saturating_add(1);
            }
        }
        players[pi].initial_team = players[pi].team;
    }
}

impl M3MultiplayerState {
    pub fn new_for_map(data: &M3Data, rng: &mut M3Rng) -> Self {
        let header = &data.film.header;
        if header.mode != 1 {
            return Self::disabled();
        }
        let game_type = M3GameType::from_i16(header.game_type);
        let options = header.game_options_flags;
        let cooperative = (options & game_options::COOPERATIVE) != 0;
        let allow_teams = (options & game_options::TEAMS) != 0;
        let host_observer = (options & M3_HOST_OBSERVER) != 0;

        let palette_team_count = data
            .mesh
            .mesh
            .palettes
            .iter()
            .filter(|p| p.marker_type == 3 && (p.flags & 0x10) == 0)
            .filter_map(|p| usize::try_from(p.team_index()).ok())
            .map(|t| t + 1)
            .max()
            .unwrap_or(0)
            .min(16);

        let raw_starts = data.mesh.header.starting_locations.clamp(0, 16) as usize;
        let starting_slots = if raw_starts > 0 {
            raw_starts
        } else {
            palette_team_count.clamp(2, 16)
        };
        let team_count = starting_slots.max(palette_team_count).clamp(1, 16);
        let reserved_mask = reserved_teams(&data.map_actions, header.game_type);

        let mut teams: Vec<M3TeamRuntime> = (0..team_count)
            .map(|t| M3TeamRuntime::new(t as i16))
            .collect();

        let first_observer_net_id = header
            .players
            .iter()
            .find(|p| p.is_observer() || (host_observer && !p.is_computer() && p.net_id == 0))
            .map(|p| p.net_id);

        let mut players: Vec<M3PlayerRuntime> = header
            .players
            .iter()
            .take(16)
            .enumerate()
            .map(|(slot, p)| {
                let is_computer = p.is_computer();
                let is_observer = !is_computer
                    && (p.is_observer()
                        || (host_observer && p.net_id == 0)
                        || first_observer_net_id
                            .is_some_and(|obs_id| p.captain != -1 && p.captain == obs_id));
                let mut flags = p.flags;
                if is_observer {
                    flags |= M3PlayerInfo::OBSERVER_FLAG;
                }
                M3PlayerRuntime {
                    slot,
                    net_id: p.net_id,
                    captain: if is_observer { -1 } else { p.captain },
                    team: if is_observer { -1 } else { p.team },
                    initial_team: if is_observer { -1 } else { p.team },
                    flags,
                    is_observer,
                    is_computer,
                    dropped: false,
                    name: p.name.clone(),
                    team_name: p.team_name.clone(),
                    primary_color: p.primary_color,
                    secondary_color: p.secondary_color,
                }
            })
            .collect();

        let active_humans: Vec<usize> = players
            .iter()
            .enumerate()
            .filter_map(|(idx, p)| (!p.is_observer && !p.is_computer).then_some(idx))
            .collect();

        if cooperative {
            for &pi in &active_humans {
                players[pi].team = 0;
                players[pi].initial_team = 0;
                if let Some(t) = teams.get_mut(0) {
                    if !t.occupied {
                        t.occupied = true;
                        t.captain_player = pi as i16;
                    }
                    t.initial_players = t.initial_players.saturating_add(1);
                    t.active_players = t.active_players.saturating_add(1);
                }
            }
            for (pi, p) in players.iter().enumerate() {
                if p.is_computer
                    && let Ok(ti) = usize::try_from(p.team)
                    && let Some(t) = teams.get_mut(ti)
                {
                    if !t.occupied {
                        t.occupied = true;
                        t.captain_player = pi as i16;
                    }
                    t.initial_players = t.initial_players.saturating_add(1);
                    t.active_players = t.active_players.saturating_add(1);
                }
            }
        } else {
            let open_slots = (0..starting_slots)
                .filter(|&t| (reserved_mask & (1u32 << (t as u32))) == 0)
                .count();
            let effective_slots = if open_slots > 0 {
                open_slots
            } else {
                starting_slots
            };
            let max_teams = if header.team_size > 0 {
                effective_slots.min(header.team_size as usize)
            } else {
                effective_slots
            };

            assign_human_teams(
                &mut players,
                &mut teams,
                &active_humans,
                TeamAssignConfig {
                    allow_teams,
                    starting_slots,
                    reserved_mask,
                    max_teams,
                },
                rng,
            );
        }

        let occupied_teams = teams.iter().filter(|t| t.occupied).count();
        let time_limit = header.time_limit;
        let time_remaining = (time_limit > 0).then_some(time_limit);

        Self {
            enabled: true,
            game_type,
            players,
            teams,
            occupied_teams,
            planning_ticks_remaining: header.planning_time,
            time_limit,
            time_remaining,
            overtime: false,
            flags: M3FlagState::default(),
            seen_flagged_monsters: false,
            seen_prey_monsters: false,
            prev_prey_alive: HashSet::new(),
            prev_assassin_alive: HashSet::new(),
            winning_team: None,
            ended_at: None,
            team_rankings: Vec::new(),
            alliance_events: Vec::new(),
            drop_events: Vec::new(),
            owner_changes: Vec::new(),
            preset_selections: HashMap::new(),
        }
    }

    pub fn team_is_occupied(&self, team: i16) -> bool {
        usize::try_from(team)
            .ok()
            .and_then(|t| self.teams.get(t))
            .is_some_and(|t| t.occupied)
    }

    pub fn team_captain(&self, team: i16) -> i16 {
        usize::try_from(team)
            .ok()
            .and_then(|t| self.teams.get(t))
            .map_or(-1, |t| t.captain_player)
    }

    pub fn is_team_captain(&self, player_slot: i16, team: i16) -> bool {
        player_slot >= 0 && self.team_captain(team) == player_slot
    }

    pub fn player_team(&self, player_slot: i16) -> i16 {
        usize::try_from(player_slot)
            .ok()
            .and_then(|i| self.players.get(i))
            .filter(|p| !p.dropped && !p.is_observer)
            .map_or(-1, |p| p.team)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_player(slot: usize, net_id: i32, captain: i32) -> M3PlayerRuntime {
        M3PlayerRuntime {
            slot,
            net_id,
            captain,
            team: -1,
            initial_team: -1,
            flags: 0,
            is_observer: false,
            is_computer: false,
            dropped: false,
            name: format!("P{slot}"),
            team_name: String::new(),
            primary_color: [0; 3],
            secondary_color: [0; 3],
        }
    }

    #[test]
    fn canonicalize_follow_breaks_cycles_by_lowest_slot() {
        let mut two = vec![1, 0];
        canonicalize_follow(&mut two);
        assert_eq!(two, vec![0, 0]);

        let mut three = vec![1, 2, 0];
        canonicalize_follow(&mut three);
        assert_eq!(three, vec![0, 0, 0]);

        let mut tail_into_cycle = vec![1, 0, 1];
        canonicalize_follow(&mut tail_into_cycle);
        assert_eq!(tail_into_cycle, vec![0, 0, 0]);
    }

    #[test]
    fn canonicalize_follow_flattens_chains_to_root_captain() {
        let mut chain_alone_root = vec![1, 2, -1];
        canonicalize_follow(&mut chain_alone_root);
        assert_eq!(chain_alone_root, vec![2, 2, 2]);

        let mut chain_self_root = vec![1, 2, 2];
        canonicalize_follow(&mut chain_self_root);
        assert_eq!(chain_self_root, vec![2, 2, 2]);
    }

    #[test]
    fn cyclic_and_chained_captains_never_leave_human_teamless() {
        let mut rng = M3Rng::new(0x1234);
        let mut players = vec![test_player(0, 10, 20), test_player(1, 20, 10)];
        let mut teams = vec![M3TeamRuntime::new(0), M3TeamRuntime::new(1)];
        assign_human_teams(
            &mut players,
            &mut teams,
            &[0, 1],
            TeamAssignConfig {
                allow_teams: true,
                starting_slots: 2,
                reserved_mask: 0,
                max_teams: 2,
            },
            &mut rng,
        );
        assert!(players[0].team >= 0);
        assert_eq!(players[0].team, players[1].team);
        assert_eq!(teams[players[0].team as usize].captain_player, 0);
        assert_eq!(teams[players[0].team as usize].active_players, 2);

        let mut chained = vec![
            test_player(0, 10, 20),
            test_player(1, 20, 30),
            test_player(2, 30, -1),
            test_player(3, 40, -1),
        ];
        let mut teams2 = vec![M3TeamRuntime::new(0), M3TeamRuntime::new(1)];
        assign_human_teams(
            &mut chained,
            &mut teams2,
            &[0, 1, 2, 3],
            TeamAssignConfig {
                allow_teams: true,
                starting_slots: 2,
                reserved_mask: 0,
                max_teams: 2,
            },
            &mut rng,
        );
        for p in &chained {
            assert!(p.team >= 0, "player {} must have a team", p.slot);
        }
        assert_eq!(chained[0].team, chained[2].team);
        assert_eq!(chained[1].team, chained[2].team);
        assert_ne!(chained[3].team, chained[2].team);
    }
}
