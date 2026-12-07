use mandrake_m3_sim::{
    CommandQueue, MAX_TICKS_PER_FRAME, NET_LEAD, NET_LEAD_STEP, NET_STARVATIONS, NET_WINDOW,
    NetGate,
};
use mandrake_rec::command::CommandPacket;
use mandrake_rec::m3::M3_WIRE_NULL;

#[test]
fn net_gate_lead_fill_starvation_pause_and_command_queue() {
    assert_eq!(MAX_TICKS_PER_FRAME, [4, 30, 4, 4]);
    let mut gate = NetGate::new_map(1);
    assert_eq!(gate.lead, NET_LEAD);
    assert_eq!(gate.max_ticks, 30);

    // Paused frame yields zero bodies and zero requested ticks.
    let paused = gate.frame(1, 0, 20, true).expect("step");
    assert_eq!((paused.bodies, paused.requested), (0, 0));

    // Starving 12 times inside NET_WINDOW bumps lead by NET_LEAD_STEP.
    let mut g = NetGate::new_map(1);
    for i in 0..NET_STARVATIONS {
        // Trigger starvation (available == 0, not filling).
        g.fill = false;
        let step = g.frame(1, 10, 10, false).expect("step");
        assert_eq!(step.bodies, 0);
        if i + 1 < NET_STARVATIONS {
            assert_eq!(g.lead, NET_LEAD);
        }
    }
    assert_eq!(g.lead, NET_LEAD + NET_LEAD_STEP);
    assert!(g.fill);
    assert!(g.local_time < NET_WINDOW);

    // Fill holds bodies at 0 until horizon - tick >= lead.
    let still_filling = g.frame(1, 10, 10 + (g.lead as u32) - 1, false).unwrap();
    assert_eq!(still_filling.bodies, 0);
    assert!(g.fill);
    let released = g.frame(1, 10, 10 + g.lead as u32, false).unwrap();
    assert_eq!(released.bodies, 1);
    assert!(!g.fill);

    // CommandQueue ring wrap-around & ordering.
    let mut q = CommandQueue::new(64);
    assert!(q.is_empty());
    let p1 = CommandPacket::parse(5, 0, M3_WIRE_NULL, &[]);
    let p2 = CommandPacket::parse(8, 1, M3_WIRE_NULL, &[]);
    assert!(q.push(p1));
    assert!(q.push(p2));
    assert_eq!(q.len(), 2);
    assert!(q.pop(4).is_none());
    assert_eq!(q.pop(5).unwrap().tick, 5);
    assert!(q.pop(7).is_none());
    assert_eq!(q.pop(8).unwrap().tick, 8);
    assert!(q.is_empty());
}
