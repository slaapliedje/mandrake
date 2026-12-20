use mandrake_common::FourCC;
use mandrake_dialogs::controls::{Behaviour, Control};
use mandrake_dialogs::resources::Resources;
use mandrake_tag::{DialogItem, Rect};

#[path = "../../mandrake-common/tests/support/require_data.rs"]
mod test_data;

#[test]
fn controls_map_plig_to_list_and_logo_to_inline_icon_popup() {
    let mut res = Resources::from_source(|_, _| None);
    let make = |kind: &[u8; 4], id: u32, rect: Rect| DialogItem {
        kind: FourCC(*kind),
        field_04: 0,
        id,
        fields_08: [0; 4],
        rect,
        name: Vec::new(),
    };
    let plig = Control::new(&make(b"plig", 4010, Rect::new(0, 0, 500, 308)), &mut res);
    assert!(matches!(plig.behaviour, Behaviour::List(_)));
    let roli = Control::new(&make(b"roli", 777, Rect::new(0, 0, 921, 570)), &mut res);
    assert!(matches!(roli.behaviour, Behaviour::List(_)));
    let logo = Control::new(
        &make(b"logo", 4000, Rect::new(665, 780, 929, 1552)),
        &mut res,
    );
    assert!(matches!(logo.behaviour, Behaviour::IconPopup(_)));
}
