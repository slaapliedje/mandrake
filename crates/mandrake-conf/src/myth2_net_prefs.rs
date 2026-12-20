const TAG_HEADER_LEN: usize = 0x40;
const PREF_GROUP: &[u8; 4] = b"pref";
const TAG_SIGNATURE: &[u8; 4] = b"mth2";

const NETW_ID: &[u8; 4] = b"netw";
const NETW_VERSION: u16 = 3;
const NETW_PAYLOAD_LEN: usize = 0x64c;
const NETW_PORT_OFFSET: usize = 0x2b4;
const NETW_ICON_OFFSET: usize = 0x2f0;
const NETW_NAME_OFFSET: usize = 0x2f4;
const NETW_NAME_BUF_LEN: usize = 0x20;
const NETW_TEAM_OFFSET: usize = 0x314;
const NETW_TEAM_BUF_LEN: usize = 0x20;
const NETW_COLORS_OFFSET: usize = 0x334;
const NETW_ADDRESS_OFFSET: usize = 0x54c;
const NETW_ADDRESS_BUF_LEN: usize = 0x100;
const DEFAULT_NET_PORT: u16 = 3453;

const META_ID: &[u8; 4] = b"meta";
const METB_ID: &[u8; 4] = b"metb";
const META_VERSION: u16 = 1;
const META_PAYLOAD_LEN: usize = 0x1b4;
const META_LOGIN_OFFSET: usize = 0x100;
const META_LOGIN_BUF_LEN: usize = 0x20;
const META_PASSWORD_OFFSET: usize = 0x120;
const META_PASSWORD_BUF_LEN: usize = 0x10;
const META_FLAGS_OFFSET: usize = 0x140;
const META_LAST_ROOM_OFFSET: usize = 0x142;
const META_FLAG_SAVE_PASSWORD: u16 = 0x0004;
const META_FLAG_UPDATE_APPEARANCE: u16 = 0x0008;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Myth2NetworkingPrefs {
    pub name: Vec<u8>,
    pub team: Vec<u8>,
    pub icon: u16,
    pub colors: [u16; 8],
    pub port: u16,
    pub address: Vec<u8>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Myth2MetaserverPrefs {
    pub login: Vec<u8>,
    pub encoded_password: Vec<u8>,
    pub save_password: bool,
    pub update_appearance: bool,
    pub last_room: Option<i16>,
}

impl std::fmt::Debug for Myth2MetaserverPrefs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Myth2MetaserverPrefs")
            .field("login", &self.login)
            .field("encoded_password", &"<REDACTED>")
            .field("save_password", &self.save_password)
            .field("update_appearance", &self.update_appearance)
            .field("last_room", &self.last_room)
            .finish()
    }
}

fn read_be_u16(buf: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([buf[offset], buf[offset + 1]])
}

fn read_be_i16(buf: &[u8], offset: usize) -> i16 {
    i16::from_be_bytes([buf[offset], buf[offset + 1]])
}

fn read_be_u32(buf: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

fn c_bytes(buf: &[u8], max_len: usize) -> Vec<u8> {
    let end = buf
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(buf.len())
        .min(max_len);
    buf[..end].to_vec()
}

fn validate_pref_payload<'a>(
    bytes: &'a [u8],
    allowed_ids: &[&[u8; 4]],
    expected_version: u16,
    payload_len: usize,
    label: &str,
) -> Result<&'a [u8], String> {
    if bytes.len() < TAG_HEADER_LEN {
        return Err(format!(
            "file is too short for a Myth II {label} preferences header ({} bytes, need at least {TAG_HEADER_LEN})",
            bytes.len()
        ));
    }

    let group = &bytes[0x24..0x28];
    let id = &bytes[0x28..0x2c];
    if group != PREF_GROUP || !allowed_ids.iter().any(|allowed| *allowed == id) {
        return Err(format!(
            "not a Myth II {label} preferences file (found {}/{})",
            String::from_utf8_lossy(group),
            String::from_utf8_lossy(id)
        ));
    }

    let sig = &bytes[0x3c..0x40];
    if sig != TAG_SIGNATURE {
        return Err(format!(
            "unexpected Myth II tag signature {:?} (expected \"mth2\")",
            String::from_utf8_lossy(sig)
        ));
    }

    let version = read_be_u16(bytes, 0x38);
    if version != expected_version {
        return Err(format!(
            "unsupported Myth II {label} preferences version {version} (expected {expected_version})"
        ));
    }

    let data_offset = read_be_u32(bytes, 0x2c) as usize;
    let payload_end = data_offset
        .checked_add(payload_len)
        .filter(|&end| data_offset >= TAG_HEADER_LEN && end <= bytes.len())
        .ok_or_else(|| {
            format!(
                "truncated Myth II {label} preferences payload (offset {data_offset}, need {payload_len} bytes, file is {} bytes)",
                bytes.len()
            )
        })?;

    Ok(&bytes[data_offset..payload_end])
}

pub fn parse_myth2_networking_prefs(bytes: &[u8]) -> Result<Myth2NetworkingPrefs, String> {
    let payload = validate_pref_payload(
        bytes,
        &[NETW_ID],
        NETW_VERSION,
        NETW_PAYLOAD_LEN,
        "networking",
    )?;

    let raw_port = read_be_u16(payload, NETW_PORT_OFFSET);
    let port = if raw_port == 0 {
        DEFAULT_NET_PORT
    } else {
        raw_port
    };
    let icon = read_be_u16(payload, NETW_ICON_OFFSET);
    let name = c_bytes(
        &payload[NETW_NAME_OFFSET..NETW_NAME_OFFSET + NETW_NAME_BUF_LEN],
        NETW_NAME_BUF_LEN - 1,
    );
    let team = c_bytes(
        &payload[NETW_TEAM_OFFSET..NETW_TEAM_OFFSET + NETW_TEAM_BUF_LEN],
        NETW_TEAM_BUF_LEN - 1,
    );

    let mut colors = [0u16; 8];
    for (i, slot) in colors.iter_mut().enumerate() {
        *slot = read_be_u16(payload, NETW_COLORS_OFFSET + i * 2);
    }

    let address = c_bytes(
        &payload[NETW_ADDRESS_OFFSET..NETW_ADDRESS_OFFSET + NETW_ADDRESS_BUF_LEN],
        NETW_ADDRESS_BUF_LEN - 1,
    );

    Ok(Myth2NetworkingPrefs {
        name,
        team,
        icon,
        colors,
        port,
        address,
    })
}

pub fn parse_myth2_metaserver_prefs(bytes: &[u8]) -> Result<Myth2MetaserverPrefs, String> {
    // Stock Myth II writes `meta` for named metaserver plugin prefs and `metb` for the generic
    // fallback `preferences/metaserver` file; both share the same v1 payload layout.
    let payload = validate_pref_payload(
        bytes,
        &[META_ID, METB_ID],
        META_VERSION,
        META_PAYLOAD_LEN,
        "metaserver",
    )?;

    let login = c_bytes(
        &payload[META_LOGIN_OFFSET..META_LOGIN_OFFSET + META_LOGIN_BUF_LEN],
        META_LOGIN_BUF_LEN - 1,
    );
    let encoded_password = c_bytes(
        &payload[META_PASSWORD_OFFSET..META_PASSWORD_OFFSET + META_PASSWORD_BUF_LEN],
        META_PASSWORD_BUF_LEN,
    );
    let flags = read_be_u16(payload, META_FLAGS_OFFSET);
    let save_password = (flags & META_FLAG_SAVE_PASSWORD) != 0;
    let update_appearance = (flags & META_FLAG_UPDATE_APPEARANCE) != 0;
    let raw_room = read_be_i16(payload, META_LAST_ROOM_OFFSET);
    let last_room = (raw_room >= 0).then_some(raw_room);

    Ok(Myth2MetaserverPrefs {
        login,
        encoded_password,
        save_password,
        update_appearance,
        last_room,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_pref_buffer(id: &[u8; 4], version: u16, payload_len: usize) -> Vec<u8> {
        let mut buf = vec![0u8; TAG_HEADER_LEN + payload_len];
        buf[0x24..0x28].copy_from_slice(PREF_GROUP);
        buf[0x28..0x2c].copy_from_slice(id);
        buf[0x2c..0x30].copy_from_slice(&(TAG_HEADER_LEN as u32).to_be_bytes());
        buf[0x38..0x3a].copy_from_slice(&version.to_be_bytes());
        buf[0x3c..0x40].copy_from_slice(TAG_SIGNATURE);
        buf
    }

    #[test]
    fn parses_synthetic_networking_prefs_fields() {
        let mut buf = make_pref_buffer(NETW_ID, NETW_VERSION, NETW_PAYLOAD_LEN);
        let p = &mut buf[TAG_HEADER_LEN..];

        p[NETW_PORT_OFFSET..NETW_PORT_OFFSET + 2].copy_from_slice(&3459u16.to_be_bytes());
        p[NETW_ICON_OFFSET..NETW_ICON_OFFSET + 2].copy_from_slice(&7u16.to_be_bytes());
        p[NETW_NAME_OFFSET..NETW_NAME_OFFSET + 6].copy_from_slice(b"Alric\0");
        p[NETW_NAME_OFFSET + 6..NETW_NAME_OFFSET + 10].copy_from_slice(b"JUNK");
        let mac_team = b"Ren\x8ee\xd5s Team";
        p[NETW_TEAM_OFFSET..NETW_TEAM_OFFSET + mac_team.len()].copy_from_slice(mac_team);
        let colors: [u16; 8] = [
            0x2800, 0x1e00, 0xe200, 0x0000, 0xd900, 0xd500, 0x1d00, 0x0001,
        ];
        for (i, &c) in colors.iter().enumerate() {
            p[NETW_COLORS_OFFSET + i * 2..NETW_COLORS_OFFSET + i * 2 + 2]
                .copy_from_slice(&c.to_be_bytes());
        }
        let addr = b"192.168.1.42:3459";
        p[NETW_ADDRESS_OFFSET..NETW_ADDRESS_OFFSET + addr.len()].copy_from_slice(addr);

        let prefs = parse_myth2_networking_prefs(&buf).expect("parse networking prefs");
        assert_eq!(prefs.port, 3459);
        assert_eq!(prefs.icon, 7);
        assert_eq!(prefs.name, b"Alric");
        assert_eq!(prefs.team, mac_team);
        assert_eq!(prefs.colors, colors);
        assert_eq!(prefs.address, addr);
    }

    #[test]
    fn networking_prefs_zero_port_defaults_and_truncates_unterminated_buffers() {
        let mut buf = make_pref_buffer(NETW_ID, NETW_VERSION, NETW_PAYLOAD_LEN);
        let p = &mut buf[TAG_HEADER_LEN..];
        p[NETW_NAME_OFFSET..NETW_NAME_OFFSET + NETW_NAME_BUF_LEN].fill(b'A');
        p[NETW_TEAM_OFFSET..NETW_TEAM_OFFSET + NETW_TEAM_BUF_LEN].fill(b'B');
        p[NETW_ADDRESS_OFFSET..NETW_ADDRESS_OFFSET + NETW_ADDRESS_BUF_LEN].fill(b'C');

        let prefs = parse_myth2_networking_prefs(&buf).expect("parse networking prefs");
        assert_eq!(prefs.port, DEFAULT_NET_PORT);
        assert_eq!(prefs.name.len(), 31);
        assert_eq!(prefs.team.len(), 31);
        assert_eq!(prefs.address.len(), 255);
    }

    #[test]
    fn networking_prefs_rejects_invalid_headers_and_truncation() {
        assert!(parse_myth2_networking_prefs(&[0u8; 16]).is_err());

        let mut wrong_group = make_pref_buffer(NETW_ID, NETW_VERSION, NETW_PAYLOAD_LEN);
        wrong_group[0x24..0x28].copy_from_slice(b"mesh");
        assert!(parse_myth2_networking_prefs(&wrong_group).is_err());

        let wrong_id = make_pref_buffer(META_ID, NETW_VERSION, NETW_PAYLOAD_LEN);
        assert!(parse_myth2_networking_prefs(&wrong_id).is_err());

        let wrong_ver = make_pref_buffer(NETW_ID, 2, NETW_PAYLOAD_LEN);
        let err = parse_myth2_networking_prefs(&wrong_ver).expect_err("wrong version");
        assert!(err.contains("version 2"), "{err}");

        let mut wrong_sig = make_pref_buffer(NETW_ID, NETW_VERSION, NETW_PAYLOAD_LEN);
        wrong_sig[0x3c..0x40].copy_from_slice(b"mth1");
        assert!(parse_myth2_networking_prefs(&wrong_sig).is_err());

        let mut truncated = make_pref_buffer(NETW_ID, NETW_VERSION, NETW_PAYLOAD_LEN);
        truncated.pop();
        assert!(parse_myth2_networking_prefs(&truncated).is_err());

        let mut bad_offset = make_pref_buffer(NETW_ID, NETW_VERSION, NETW_PAYLOAD_LEN);
        bad_offset[0x2c..0x30].copy_from_slice(&32u32.to_be_bytes());
        assert!(parse_myth2_networking_prefs(&bad_offset).is_err());
    }

    #[test]
    fn parses_synthetic_metaserver_prefs_fields_and_flags() {
        let mut buf = make_pref_buffer(META_ID, META_VERSION, META_PAYLOAD_LEN);
        let p = &mut buf[TAG_HEADER_LEN..];

        let login = b"Ren\x8ee";
        p[META_LOGIN_OFFSET..META_LOGIN_OFFSET + login.len()].copy_from_slice(login);
        let encoded_pw = [0x2c, 0xd7, 0xc3, 0xf3, 0x1d, 0xe5];
        p[META_PASSWORD_OFFSET..META_PASSWORD_OFFSET + encoded_pw.len()]
            .copy_from_slice(&encoded_pw);
        p[META_PASSWORD_OFFSET + encoded_pw.len() + 1] = 0xaa;
        p[META_FLAGS_OFFSET..META_FLAGS_OFFSET + 2].copy_from_slice(
            &(META_FLAG_SAVE_PASSWORD | META_FLAG_UPDATE_APPEARANCE).to_be_bytes(),
        );
        p[META_LAST_ROOM_OFFSET..META_LAST_ROOM_OFFSET + 2].copy_from_slice(&12i16.to_be_bytes());

        let prefs = parse_myth2_metaserver_prefs(&buf).expect("parse metaserver prefs");
        assert_eq!(prefs.login, login);
        assert_eq!(prefs.encoded_password, encoded_pw);
        assert!(prefs.save_password);
        assert!(prefs.update_appearance);
        assert_eq!(prefs.last_room, Some(12));

        let mut unchecked = make_pref_buffer(METB_ID, META_VERSION, META_PAYLOAD_LEN);
        let up = &mut unchecked[TAG_HEADER_LEN..];
        up[META_LOGIN_OFFSET..META_LOGIN_OFFSET + 5].copy_from_slice(b"Guest");
        up[META_FLAGS_OFFSET..META_FLAGS_OFFSET + 2].copy_from_slice(&0x0001u16.to_be_bytes());
        up[META_LAST_ROOM_OFFSET..META_LAST_ROOM_OFFSET + 2]
            .copy_from_slice(&(-1i16).to_be_bytes());

        let prefs2 = parse_myth2_metaserver_prefs(&unchecked).expect("parse metb prefs");
        assert_eq!(prefs2.login, b"Guest");
        assert!(prefs2.encoded_password.is_empty());
        assert!(!prefs2.save_password);
        assert!(!prefs2.update_appearance);
        assert_eq!(prefs2.last_room, None);
    }

    #[test]
    fn metaserver_prefs_rejects_invalid_headers_and_truncation() {
        assert!(parse_myth2_metaserver_prefs(&[0u8; 8]).is_err());

        let mut wrong_group = make_pref_buffer(META_ID, META_VERSION, META_PAYLOAD_LEN);
        wrong_group[0x24..0x28].copy_from_slice(b"stli");
        assert!(parse_myth2_metaserver_prefs(&wrong_group).is_err());

        let wrong_id = make_pref_buffer(NETW_ID, META_VERSION, META_PAYLOAD_LEN);
        assert!(parse_myth2_metaserver_prefs(&wrong_id).is_err());

        let wrong_ver = make_pref_buffer(META_ID, 2, META_PAYLOAD_LEN);
        let err = parse_myth2_metaserver_prefs(&wrong_ver).expect_err("wrong version");
        assert!(err.contains("version 2"), "{err}");

        let mut truncated = make_pref_buffer(META_ID, META_VERSION, META_PAYLOAD_LEN);
        truncated.pop();
        assert!(parse_myth2_metaserver_prefs(&truncated).is_err());
    }

    #[test]
    fn metaserver_prefs_debug_redacts_encoded_password() {
        let prefs = Myth2MetaserverPrefs {
            login: b"Alric".to_vec(),
            encoded_password: vec![0x2c, 0xd7, 0xc3, 0xf3, b'X', b'Y', b'Z'],
            save_password: true,
            update_appearance: false,
            last_room: Some(3),
        };
        let rendered = format!("{prefs:?}");
        assert!(rendered.contains("<REDACTED>"), "{rendered}");
        assert!(!rendered.contains("215"), "{rendered}");
        assert!(!rendered.contains("XYZ"), "{rendered}");
        assert!(
            !rendered.contains(&format!("{:?}", prefs.encoded_password)),
            "{rendered}"
        );
    }
}
