use std::net::{SocketAddr, TcpListener};
use std::time::Duration;

use mandrake_net::endpoint::{Endpoint, Event, Host, HostEvent, HostMode, HostOptions, Joiner};
use mandrake_net::game_description::{
    FLAG_PASSWORD, GameDescription, GameParameters, PARAMETERS_SIZE, Plugin, PluginList,
};
use mandrake_net::game_kind::GameKind;
use mandrake_net::lobby::{InvalidGame, check_as_with_checksum};
use mandrake_net::metaserver::client::{
    ClientPhase, KEEPALIVE_INTERVAL_MS, LoginConfig, MetaserverClient, MetaserverEvent,
};
use mandrake_net::metaserver::crypto::{
    AuthType, CIPHER_OVERHEAD, CryptoError, DH_GENERATOR, DH_PRIME, DhKeyPair, decode_payload,
    decode_saved_password, dh_derive_session_key, dh_power_mod, encode_payload,
    encode_payload_with_nonce, encode_saved_password, md5_hex, password_challenge_response,
};
use mandrake_net::metaserver::wire::{
    BUDDY_LIST_SLOTS, BuddyEntry, ChatPacket, FrameSplitter, GameAuxData, GameListEntry,
    GamePlayerTeamEntry, GamePlayerTeams, GameScorePacket, GameScorePlayer, GameScoreTeam,
    HEADER_SIZE, HostProxyConnect, LoginPacket, MAX_PACKET_SIZE, MetaserverGameBlob,
    MetaserverPacket, MetaserverPlayerData, MetaserverWireError, OrderMember, PROTOCOL_VERSION,
    PlayerAuxData, PlayerInfoReply, PlayerListEntry, PlayerSearchEntry, RoomInfo, TeamResult,
    encode_frame, kind, message_code, player_mode, verb,
};
use mandrake_net::player_data::{
    Appearance, BUILD_NUMBER, GAMEPLAY_VERSION, JoinRequest, PlayerData, fixed,
};
use mandrake_net::topology::{Denial, HostTopology};
use mandrake_net::transport::Connection;
use mandrake_net::wire::Body;

#[test]
fn dh_key_agreement_matches_both_sides() {
    assert_eq!(dh_power_mod(DH_GENERATOR, 0, DH_PRIME), 1);
    assert_eq!(dh_power_mod(DH_GENERATOR, 1, DH_PRIME), DH_GENERATOR);

    let alice = DhKeyPair::from_private_lanes([1234, 5678, 9012, 32715]);
    let carol = DhKeyPair::from_private_lanes([22222, 3333, 4444, 15555]);

    let k_alice = alice.derive_session_key(&carol.public_key);
    let k_carol = carol.derive_session_key(&alice.public_key);
    assert_eq!(k_alice, k_carol);
    assert_eq!(
        k_alice,
        dh_derive_session_key(&alice.private_key, &carol.public_key)
    );

    for _ in 0..8 {
        let a = DhKeyPair::generate();
        let b = DhKeyPair::generate();
        assert_eq!(
            a.derive_session_key(&b.public_key),
            b.derive_session_key(&a.public_key)
        );
    }
}

#[test]
fn payload_cipher_round_trips_and_rejects_tampering() {
    let key = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
    let wrong_key = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x89];

    for len in [0usize, 1, 7, 8, 25, 128, 1024] {
        let plain: Vec<u8> = (0..len)
            .map(|i| (i.wrapping_mul(37) ^ 0x5a) as u8)
            .collect();
        let cipher = encode_payload_with_nonce(&plain, &key, [1, 2, 3, 4], [5, 6, 7, 8]);
        assert_eq!(cipher.len(), plain.len() + CIPHER_OVERHEAD);
        assert_eq!(decode_payload(&cipher, &key).unwrap(), plain);
        assert_eq!(
            decode_payload(&cipher, &wrong_key),
            Err(CryptoError::IntegrityCheckFailed)
        );
    }

    let plain = b"hello metaserver payload";
    let cipher = encode_payload(plain, &key);
    assert_eq!(decode_payload(&cipher, &key).unwrap(), plain);

    for bit_pos in 0..cipher.len() {
        let mut tampered = cipher.clone();
        tampered[bit_pos] ^= 0x01;
        assert_eq!(
            decode_payload(&tampered, &key),
            Err(CryptoError::IntegrityCheckFailed),
            "tamper at byte {bit_pos} was not rejected"
        );
    }

    assert_eq!(
        decode_payload(&[0u8; CIPHER_OVERHEAD - 1], &key),
        Err(CryptoError::PayloadTooShort(CIPHER_OVERHEAD - 1))
    );
}

#[test]
fn md5_matches_rfc1321_standard_vectors() {
    let vectors = [
        (&b""[..], "d41d8cd98f00b204e9800998ecf8427e"),
        (b"a", "0cc175b9c0f1b6a831c399e269772661"),
        (b"abc", "900150983cd24fb0d6963f7d28e17f72"),
        (b"message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
        (
            b"abcdefghijklmnopqrstuvwxyz",
            "c3fcd3d76192e4007dfb496cca67e13b",
        ),
        (
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
            "d174ab98d277d9f5a5611c2c9f419d9f",
        ),
        (
            b"12345678901234567890123456789012345678901234567890123456789012345678901234567890",
            "57edf4a22be3c955ac49da2e2107b67a",
        ),
    ];
    for (input, expected) in vectors {
        assert_eq!(md5_hex(input), expected);
    }
}

#[test]
fn password_challenge_response_all_auth_types() {
    let salt: [u8; 16] = *b"0123456789abcdef";

    let plain_resp = password_challenge_response(b"secret", &salt, AuthType::Plaintext);
    assert_eq!(plain_resp.len(), 16);
    assert_eq!(&plain_resp[..7], b"secret\0");
    assert!(plain_resp[7..].iter().all(|&b| b == 0));

    let legacy_resp = password_challenge_response(b"secret", &salt, AuthType::Legacy);
    assert_eq!(legacy_resp.len(), 16);
    // Compute expected legacy 3-pass transform directly.
    let mut expected_legacy = *b"secret\0#########";
    for i in 0..16 {
        expected_legacy[i] ^= salt[i];
    }
    for i in 1..16 {
        expected_legacy[i] ^= expected_legacy[i - 1];
    }
    for i in 1..16 {
        expected_legacy[i] = !(expected_legacy[i].wrapping_mul(expected_legacy[i - 1]));
    }
    assert_eq!(legacy_resp, expected_legacy);

    let md5_resp = password_challenge_response(b"secret", &salt, AuthType::Md5);
    assert_eq!(md5_resp.len(), 64);
    let mut xored = b"secret".to_vec();
    for i in 0..xored.len() {
        xored[i] ^= salt[i];
    }
    let expected_hex = md5_hex(&xored);
    assert_eq!(&md5_resp[..32], expected_hex.as_bytes());
    assert_eq!(md5_resp[32], 0);
    assert!(md5_resp[33..].iter().all(|&b| b == 0));

    // When password[i] == salt[i], XOR yields 0 and truncates the C-string before MD5.
    let nul_trigger_resp = password_challenge_response(b"0X", &salt, AuthType::Md5);
    assert_eq!(&nul_trigger_resp[..32], md5_hex(b"").as_bytes());
}

#[test]
fn saved_password_obfuscation_bijects_nonzero_bytes() {
    let all_nonzero: Vec<u8> = (1u8..=255u8).collect();
    let encoded = encode_saved_password(&all_nonzero);
    assert_eq!(encoded.len(), all_nonzero.len());
    assert!(!encoded.contains(&0));
    assert_eq!(decode_saved_password(&encoded), all_nonzero);

    let sample = b"MyMyth2Pass!99";
    let enc = encode_saved_password(sample);
    assert_ne!(enc, sample);
    assert_eq!(decode_saved_password(&enc), sample);
}

fn sample_game_description() -> GameDescription {
    let mut params = GameParameters::read(&[0u8; PARAMETERS_SIZE]);
    params.mode = 1;
    params.game_type = 2;
    params.options = 0x102;
    params.time_limit = 18000;
    params.mesh = *b"wabe";
    params.difficulty = 2;
    params.max_players = 8;
    params.seed_low = 0x1234;
    params.field_16 = -1;
    params.seed = 0x5678_1234;
    params.planning_time = 900;
    params.flags = 1;
    params.build = BUILD_NUMBER;
    params.version = u32::from(GAMEPLAY_VERSION);
    params.plugin_count = 1;
    GameDescription {
        parameters: params,
        plugins: PluginList(vec![Plugin {
            checksum: 0x5982_c2c9,
            name: b"Myth II 1.8.5".to_vec(),
            url: b"http://www.projectmagma.net".to_vec(),
        }]),
        foundation_checksum: 0xdead_beef,
        field_230: 0x1122_3344,
        flags: FLAG_PASSWORD,
        player_count: 3,
        game_name: b"Gimble Room".to_vec(),
        map_name: b"Gimble in the Wabe".to_vec(),
    }
}

fn sample_player_data() -> MetaserverPlayerData {
    let app = Appearance {
        field_00: 3,
        rank: 5,
        name: fixed(b"Alric"),
        team_name: fixed(b"Legion"),
        colors: [0xffff, 0x0000, 0x8000, 0, 0x1000, 0x2000, 0x3000, 0],
    };
    MetaserverPlayerData::from_appearance(&app, false)
}

#[test]
fn game_blob_and_player_data_round_trip() {
    let desc = sample_game_description();
    let blob = MetaserverGameBlob::from_game_description(&desc, 7);
    assert_eq!(blob.room_id(), 7);
    let raw = blob.to_bytes();
    let decoded = MetaserverGameBlob::read(&raw).unwrap();
    assert_eq!(decoded, blob);
    let (desc2, room_id) = decoded.to_game_description();
    assert_eq!(room_id, 7);
    assert_eq!(desc2.foundation_checksum, desc.foundation_checksum);
    assert_eq!(desc2.field_230, desc.field_230);
    assert_eq!(desc2.flags, desc.flags);
    assert_eq!(desc2.player_count, desc.player_count);
    assert_eq!(desc2.game_name, desc.game_name);
    assert_eq!(desc2.map_name, desc.map_name);
    assert_eq!(desc2.plugins, desc.plugins);

    let pd = sample_player_data();
    let pd_raw = pd.to_bytes();
    let pd2 = MetaserverPlayerData::read(&pd_raw).unwrap();
    assert_eq!(pd2, pd);
    assert_eq!(pd2.to_appearance().name, fixed::<32>(b"Alric"));
    assert_eq!(pd2.to_appearance().team_name, fixed::<32>(b"Legion"));
    assert_eq!(pd2.to_appearance().colors, pd.colors);
}

#[test]
fn chat_packet_round_trips() {
    let chat = ChatPacket::new(
        [0xaaaa, 0xbbbb, 0xcccc, 0],
        1,
        42,
        99,
        b"Alric".to_vec(),
        b"Ready for Gimble?".to_vec(),
    );
    let raw = chat.to_bytes();
    let decoded = ChatPacket::read(&raw).unwrap();
    assert_eq!(decoded, chat);
}

#[test]
fn every_metaserver_packet_round_trips_unencrypted_and_encrypted() {
    let pd_raw = sample_player_data().to_bytes();
    let gb_raw =
        MetaserverGameBlob::from_game_description(&sample_game_description(), 2).to_bytes();
    let p_aux = PlayerAuxData {
        verb: verb::ADD,
        flags: 1,
        ranking: 1500,
        player_id: 101,
        room_id: 2,
        caste_icon: 12,
        player_data_length: pd_raw.len() as u16,
        order_id: 7,
        unused: 0,
    };
    let g_aux = GameAuxData {
        game_id: 500,
        host_ip: 0x7f00_0001,
        port: 3453,
        verb: verb::ADD as u8,
        game_version: 0,
        seconds_remaining: 600,
        creating_player_id: 101,
        game_data_length: gb_raw.len() as u16,
        unused_16: [0; 2],
        unused_18: [0; 8],
    };

    let mut info = PlayerInfoReply {
        user_id: 101,
        order_id: 7,
        icon_index: 3,
        caste_icon: 12,
        colors: [1, 2, 3, 0, 4, 5, 6, 0],
        totals: [120, 45],
        strings: [
            b"alric".to_vec(),
            b"Legion".to_vec(),
            b"The Nine".to_vec(),
            b"Madrigal".to_vec(),
            b"West".to_vec(),
            b"Province".to_vec(),
            b"Victory awaits.".to_vec(),
        ],
        ..PlayerInfoReply::default()
    };
    info.scores[0].games_played = 10;
    info.scores[0].wins = 7;
    info.scores[35].points = -25;
    info.ranks[0].name = fixed(b"Overall");
    info.ranks[0].values[0] = 1500;
    info.ranks[35].values[9] = 42;

    let mut score = GameScorePacket {
        game_id: 500,
        game_type: 2,
        time_limit: 18000,
        elapsed_time: 5400,
        host_player_id: 101,
        player_count: 2,
        team_count: 2,
        ..GameScorePacket::default()
    };
    score.teams[0] = GameScoreTeam {
        place: 0,
        captain_index: 0,
        valid: 1,
        eliminated: 0,
        time_of_elimination: 0,
    };
    score.players = vec![GameScorePlayer::default(); 16];
    score.players[0] = GameScorePlayer {
        team_index: 0,
        finished: 1,
        time_played: 6_000,
        units_killed: 12,
        units_lost: 3,
        damage_given: 450,
        damage_taken: 120,
        metaserver_id: 101,
    };

    let mut buddies = [BuddyEntry::default(); BUDDY_LIST_SLOTS];
    buddies[0] = BuddyEntry {
        player_id: 202,
        buddy_type: 1,
        padding: [0; 3],
    };

    let packets: Vec<MetaserverPacket> = vec![
        MetaserverPacket::RoomList(vec![RoomInfo {
            room_id: 1,
            player_count: 14,
            host_ip: 0x7f00_0001,
            port: 6322,
            game_count: 2,
            room_type: 1,
            room_flags: 3,
            unused: [0; 4],
        }]),
        MetaserverPacket::PlayerList(vec![PlayerListEntry {
            aux: p_aux,
            raw_data: pd_raw.clone(),
        }]),
        MetaserverPacket::GameList(vec![GameListEntry {
            aux: g_aux,
            raw_data: gb_raw.clone(),
        }]),
        MetaserverPacket::Message {
            code: message_code::ROOM_LOGIN_OK,
            text: b"Welcome".to_vec(),
        },
        MetaserverPacket::ServerNotice {
            code: 1,
            text: b"Maintenance soon".to_vec(),
        },
        MetaserverPacket::DataChunkRequest {
            file_type: 1,
            offset: 64,
            length: 256,
            salt: 0x1234_5678,
        },
        MetaserverPacket::PasswordChallenge {
            auth_type: 2,
            salt: *b"saltsaltsaltsalt",
        },
        MetaserverPacket::LoginSuccessful {
            user_id: 101,
            order_id: 7,
            unused: 0,
            token: [0xab; 32],
        },
        MetaserverPacket::SetPlayerDataFromServer {
            aux: p_aux,
            data: pd_raw.clone(),
        },
        MetaserverPacket::RoomLoginSuccessful {
            user_id: 101,
            unused: 0,
            max_players_per_room: 50,
            extra: Vec::new(),
        },
        MetaserverPacket::MessageOfTheDay(b"Welcome to the lobby".to_vec()),
        MetaserverPacket::Unused0b(vec![1, 2, 3]),
        MetaserverPacket::VersionCheckRequest,
        MetaserverPacket::GameSearchReply(vec![GameListEntry {
            aux: g_aux,
            raw_data: gb_raw.clone(),
        }]),
        MetaserverPacket::PlayerSearchReply(vec![PlayerSearchEntry {
            room_id: 2,
            aux: p_aux,
            raw_data: pd_raw.clone(),
        }]),
        MetaserverPacket::BuddyQueryReply(vec![PlayerSearchEntry {
            room_id: 3,
            aux: p_aux,
            raw_data: pd_raw.clone(),
        }]),
        MetaserverPacket::OrderQueryReply(vec![PlayerSearchEntry {
            room_id: 4,
            aux: p_aux,
            raw_data: pd_raw.clone(),
        }]),
        MetaserverPacket::PlayerInfoReply(Box::new(info)),
        MetaserverPacket::UpdateInfo {
            major: 1,
            minor: 8,
            patch: 5,
            build: BUILD_NUMBER,
            extra: Vec::new(),
        },
        MetaserverPacket::BuddyList(buddies),
        MetaserverPacket::OrderMemberList(vec![OrderMember {
            player_id: 303,
            flags: 2,
        }]),
        MetaserverPacket::Url {
            header_extra: [0, 0, 0, 1],
            message: b"Open stats?".to_vec(),
            url: b"https://example.invalid/stats".to_vec(),
        },
        MetaserverPacket::HostProxyConnect(HostProxyConnect {
            port: 3453,
            host: b"127.0.0.1".to_vec(),
        }),
        MetaserverPacket::Login(Box::new(LoginPacket::new(b"alric", false, true, &pd_raw))),
        MetaserverPacket::RoomLogin {
            token: [0xcd; 32],
            login: b"alric".to_vec(),
        },
        MetaserverPacket::Logout,
        MetaserverPacket::SetPlayerData(pd_raw.clone()),
        MetaserverPacket::GameData {
            port: 3453,
            order_index: 1,
            game_data: gb_raw,
        },
        MetaserverPacket::RemoveGame,
        MetaserverPacket::ChangeRoom { room_id: 2 },
        MetaserverPacket::SetPlayerMode {
            mode: player_mode::DEAF,
        },
        MetaserverPacket::DataChunkReply([1, 2, 3, 4]),
        MetaserverPacket::PasswordResponse(vec![0x41; 64]),
        MetaserverPacket::RequestFullUpdate,
        MetaserverPacket::GamePlayerList {
            game_id: 500,
            player_ids: vec![101, 202],
        },
        MetaserverPacket::GameScore(Box::new(score)),
        MetaserverPacket::ResetGame,
        MetaserverPacket::StartGame {
            time_limit_secs: 600,
            unused: [0; 8],
        },
        MetaserverPacket::VersionControl {
            protocol_version: PROTOCOL_VERSION,
            game_version: u32::from(GAMEPLAY_VERSION),
            language: 0,
            build_number: u32::from(BUILD_NUMBER),
        },
        MetaserverPacket::PlayerSearchQuery {
            query: b"Alric".to_vec(),
        },
        MetaserverPacket::BuddyQuery,
        MetaserverPacket::OrderQuery,
        MetaserverPacket::UpdateBuddy {
            player_id: 202,
            action: 1,
        },
        MetaserverPacket::PlayerInfoQuery { player_id: 101 },
        MetaserverPacket::UpdatePlayerInfo {
            city: b"Madrigal".to_vec(),
            state: b"West".to_vec(),
            country: b"Province".to_vec(),
            quote: b"For the light".to_vec(),
        },
        MetaserverPacket::GamePlayerTeams(GamePlayerTeams {
            game_id: 500,
            flags: 0,
            teams: vec![
                GamePlayerTeamEntry {
                    player_id: 101,
                    team_index: 0,
                    unused: 0,
                },
                GamePlayerTeamEntry {
                    player_id: 202,
                    team_index: 1,
                    unused: 0,
                },
            ],
        }),
        MetaserverPacket::RoomBroadcast(
            ChatPacket::new([0; 4], 0, 101, 0, b"Alric".to_vec(), b"Hello".to_vec()).to_bytes(),
        ),
        MetaserverPacket::DirectedData {
            target_id: 202,
            sender_id: 101,
            payload: ChatPacket::new([0; 4], 1, 101, 202, b"Alric".to_vec(), b"Psst".to_vec())
                .to_bytes(),
        },
        MetaserverPacket::Keepalive,
        MetaserverPacket::SessionKey([1, 2, 3, 4, 5, 6, 7, 8]),
        MetaserverPacket::RecordingStreamHeader(vec![0xaa, 0xbb, 0xcc]),
        MetaserverPacket::RecordingStreamCommand(vec![0x11, 0x22, 0x33, 0x44]),
        MetaserverPacket::RecordingStreamEnd { final_tick: 12345 },
    ];

    let session_key = [0x91, 0xa2, 0xb3, 0xc4, 0xd5, 0xe6, 0xf7, 0x08];
    for key in [None, Some(session_key)] {
        let mut splitter = FrameSplitter::new();
        splitter.set_session_key(key);
        for pkt in &packets {
            let wire = pkt.encode(key.as_ref()).unwrap();
            // Feed in small chunks to exercise streaming reassembly.
            for chunk in wire.chunks(13) {
                splitter.push(chunk);
            }
            let raw = splitter.next_frame().unwrap().expect("one frame");
            let decoded = MetaserverPacket::decode_raw(&raw).unwrap();
            assert_eq!(decoded, *pkt, "mismatch on packet kind {:#06x}", pkt.kind());
            assert_eq!(splitter.next_frame().unwrap(), None);
        }
    }
}

#[test]
fn frame_splitter_enforces_magic_and_size_bounds() {
    let mut s = FrameSplitter::new();
    s.push(&[0xBE, 0xEF, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08]);
    assert_eq!(s.next_frame(), Err(MetaserverWireError::BadMagic(0xBEEF)));

    let mut s = FrameSplitter::new();
    s.push(&[0xDE, 0xAD, 0x00, 0x00, 0x00, 0x00, 0x00, 0x07]);
    assert_eq!(s.next_frame(), Err(MetaserverWireError::BadLength(7)));

    let mut s = FrameSplitter::new();
    s.push(&[0xDE, 0xAD, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01]);
    assert_eq!(
        s.next_frame(),
        Err(MetaserverWireError::BadLength((MAX_PACKET_SIZE + 1) as u32))
    );

    let oversize = vec![0u8; MAX_PACKET_SIZE - HEADER_SIZE + 1];
    assert_eq!(
        encode_frame(kind::RECORDING_STREAM_COMMAND, &oversize, None),
        Err(MetaserverWireError::TooLong(MAX_PACKET_SIZE + 1))
    );
}

#[test]
fn metaserver_client_full_login_room_chat_game_scoring_and_recording_flow() {
    let config = LoginConfig {
        login_host: "meta.local".to_string(),
        login_port: 6321,
        login: b"alric".to_vec(),
        password: b"swordfish".to_vec(),
        guest: false,
        update_appearance: true,
        player_data: sample_player_data(),
        language: 0,
        game_kind: mandrake_net::game_kind::GameKind::Myth2,
    };
    let client_dh = DhKeyPair::from_private_lanes([101, 202, 303, 404]);
    let login_srv_dh = DhKeyPair::from_private_lanes([505, 606, 707, 808]);
    let mut client = MetaserverClient::with_keypair(config, client_dh, 0);
    assert_eq!(client.phase(), ClientPhase::LoginDhWait);

    // 1. Client sends unencrypted 0x00cb DH public key.
    let mut srv_split = FrameSplitter::new();
    srv_split.push(&client.take_outgoing());
    let first = MetaserverPacket::decode_raw(&srv_split.next_frame().unwrap().unwrap()).unwrap();
    let MetaserverPacket::SessionKey(client_pub) = first else {
        panic!("expected SessionKey, got {first:?}");
    };
    let login_key = login_srv_dh.derive_session_key(&client_pub);
    srv_split.set_session_key(Some(login_key));

    // 2. Login server sends its DH public key -> client encrypts and sends 0x0064 Login.
    client.receive(
        &MetaserverPacket::SessionKey(login_srv_dh.public_key)
            .encode(None)
            .unwrap(),
    );
    assert!(client.poll(10).is_empty());
    assert_eq!(client.phase(), ClientPhase::LoginAuthWait);

    srv_split.push(&client.take_outgoing());
    let login_pkt =
        MetaserverPacket::decode_raw(&srv_split.next_frame().unwrap().unwrap()).unwrap();
    assert!(matches!(login_pkt, MetaserverPacket::Login(_)));

    // 3. Login server sends MD5 challenge (auth_type = 2) -> client replies with 0x006d.
    let salt = *b"1234567890abcdef";
    client.receive(
        &MetaserverPacket::PasswordChallenge { auth_type: 2, salt }
            .encode(Some(&login_key))
            .unwrap(),
    );
    assert!(client.poll(20).is_empty());
    srv_split.push(&client.take_outgoing());
    let pwd_pkt = MetaserverPacket::decode_raw(&srv_split.next_frame().unwrap().unwrap()).unwrap();
    let expected_resp = password_challenge_response(b"swordfish", &salt, AuthType::Md5);
    assert_eq!(pwd_pkt, MetaserverPacket::PasswordResponse(expected_resp));

    // 4. Login server requests version check -> client replies with 0x0073.
    client.receive(
        &MetaserverPacket::VersionCheckRequest
            .encode(Some(&login_key))
            .unwrap(),
    );
    assert!(client.poll(30).is_empty());
    srv_split.push(&client.take_outgoing());
    let ver_pkt = MetaserverPacket::decode_raw(&srv_split.next_frame().unwrap().unwrap()).unwrap();
    assert_eq!(
        ver_pkt,
        MetaserverPacket::VersionControl {
            protocol_version: PROTOCOL_VERSION,
            game_version: u32::from(GAMEPLAY_VERSION),
            language: 0,
            build_number: u32::from(BUILD_NUMBER),
        }
    );

    // 5. Login server sends 0x0007 LoginSuccessful + 0x0000 RoomList (one with host_ip=0 reusing login_host).
    let token = [0x77u8; 32];
    let room = RoomInfo {
        room_id: 5,
        player_count: 1,
        host_ip: 0,
        port: 6325,
        game_count: 0,
        room_type: 1,
        room_flags: 3,
        unused: [0; 4],
    };
    client.receive(
        &MetaserverPacket::LoginSuccessful {
            user_id: 42,
            order_id: 9,
            unused: 0,
            token,
        }
        .encode(Some(&login_key))
        .unwrap(),
    );
    client.receive(
        &MetaserverPacket::RoomList(vec![room])
            .encode(Some(&login_key))
            .unwrap(),
    );
    let evs = client.poll(40);
    assert_eq!(client.phase(), ClientPhase::LoginReady);
    assert_eq!(client.user_id(), Some(42));
    assert_eq!(client.order_id(), 9);
    assert!(evs.contains(&MetaserverEvent::LoggedIn {
        user_id: 42,
        order_id: 9
    }));
    assert!(evs.contains(&MetaserverEvent::RoomList(vec![room])));

    // 6. Phase 2: connect to room 5 (reuses login_host because host_ip <= 0).
    let room_client_dh = DhKeyPair::from_private_lanes([1111, 2222, 3333, 4444]);
    let room_srv_dh = DhKeyPair::from_private_lanes([5555, 6666, 7777, 8888]);
    let target = client
        .connect_room_with_keypair(5, room_client_dh, 50)
        .expect("room target");
    assert_eq!(target.host, "meta.local");
    assert_eq!(target.port, 6325);
    assert_eq!(client.phase(), ClientPhase::RoomDhWait { room_id: 5 });

    let mut room_split = FrameSplitter::new();
    room_split.push(&client.take_outgoing());
    let MetaserverPacket::SessionKey(room_c_pub) =
        MetaserverPacket::decode_raw(&room_split.next_frame().unwrap().unwrap()).unwrap()
    else {
        panic!("expected room SessionKey");
    };
    let room_key = room_srv_dh.derive_session_key(&room_c_pub);
    room_split.set_session_key(Some(room_key));

    client.receive(
        &MetaserverPacket::SessionKey(room_srv_dh.public_key)
            .encode(None)
            .unwrap(),
    );
    assert!(client.poll(60).is_empty());
    assert_eq!(client.phase(), ClientPhase::RoomLoginWait { room_id: 5 });

    room_split.push(&client.take_outgoing());
    let rl = MetaserverPacket::decode_raw(&room_split.next_frame().unwrap().unwrap()).unwrap();
    assert_eq!(
        rl,
        MetaserverPacket::RoomLogin {
            token,
            login: b"alric".to_vec()
        }
    );
    let pd_pkt = MetaserverPacket::decode_raw(&room_split.next_frame().unwrap().unwrap()).unwrap();
    assert!(matches!(pd_pkt, MetaserverPacket::SetPlayerData(_)));

    // 7. Room server accepts login, sends MOTD, player list, game list, keepalive, proxy connect.
    client.receive(
        &MetaserverPacket::RoomLoginSuccessful {
            user_id: 42,
            unused: 0,
            max_players_per_room: 64,
            extra: Vec::new(),
        }
        .encode(Some(&room_key))
        .unwrap(),
    );
    client.receive(
        &MetaserverPacket::Message {
            code: message_code::ROOM_LOGIN_OK,
            text: Vec::new(),
        }
        .encode(Some(&room_key))
        .unwrap(),
    );
    client.receive(
        &MetaserverPacket::MessageOfTheDay(b"GLHF".to_vec())
            .encode(Some(&room_key))
            .unwrap(),
    );
    client.receive(&MetaserverPacket::Keepalive.encode(Some(&room_key)).unwrap());
    client.receive(
        &MetaserverPacket::HostProxyConnect(HostProxyConnect {
            port: 9999,
            host: b"127.0.0.1".to_vec(),
        })
        .encode(Some(&room_key))
        .unwrap(),
    );
    let evs = client.poll(70);
    assert_eq!(client.phase(), ClientPhase::InRoom { room_id: 5 });
    assert_eq!(client.motd(), Some(&b"GLHF"[..]));
    assert!(evs.contains(&MetaserverEvent::RoomEntered {
        room_id: 5,
        user_id: 42,
        max_players_per_room: 64,
    }));
    assert!(
        evs.contains(&MetaserverEvent::HostProxyConnect(HostProxyConnect {
            port: 9999,
            host: b"127.0.0.1".to_vec(),
        }))
    );
    // Keepalive echo was immediately queued.
    room_split.push(&client.take_outgoing());
    assert_eq!(
        MetaserverPacket::decode_raw(&room_split.next_frame().unwrap().unwrap()).unwrap(),
        MetaserverPacket::Keepalive
    );

    // 8. Proactive keepalive after 180 s idle.
    assert!(client.poll(70 + KEEPALIVE_INTERVAL_MS - 1).is_empty());
    assert!(client.take_outgoing().is_empty());
    assert!(client.poll(70 + KEEPALIVE_INTERVAL_MS).is_empty());
    room_split.push(&client.take_outgoing());
    assert_eq!(
        MetaserverPacket::decode_raw(&room_split.next_frame().unwrap().unwrap()).unwrap(),
        MetaserverPacket::Keepalive
    );

    // 9. Chat, whisper, game host, scoring, recording stream, and logout.
    let now = 70 + KEEPALIVE_INTERVAL_MS + 100;
    let chat = ChatPacket::new([0; 4], 0, 42, 0, b"Alric".to_vec(), b"Hi".to_vec());
    assert!(client.send_room_chat(&chat, now));
    assert!(client.send_whisper(99, &chat, now));

    let blob = MetaserverGameBlob::from_game_description(&sample_game_description(), 5);
    assert!(client.add_game(3453, 0, &blob, now));
    assert!(client.set_in_game(true, now));
    assert!(client.set_player_mode(player_mode::DEAF, now));
    assert!(client.reset_game_scoring(now));
    assert!(client.send_game_player_list(700, &[42, 99], now));
    assert!(client.send_game_player_teams(
        GamePlayerTeams {
            game_id: 700,
            flags: 0,
            teams: vec![GamePlayerTeamEntry {
                player_id: 42,
                team_index: 0,
                unused: 0,
            }],
        },
        now,
    ));
    assert!(client.send_start_game(600, now));

    // Recording stream gated on recording_stream_enabled.
    assert!(!client.send_recording_header(b"hdr", now));
    client.set_recording_stream_enabled(true);
    assert!(client.send_recording_header(b"hdr", now));
    assert!(client.send_recording_command(b"cmd", now));
    assert!(client.send_recording_end(900, now));
    assert!(client.send_game_score(GameScorePacket::default(), now));
    assert!(client.remove_game(now));
    client.logout(now);
    assert_eq!(client.phase(), ClientPhase::Disconnected);

    room_split.push(&client.take_outgoing());
    let mut kinds = Vec::new();
    while let Some(raw) = room_split.next_frame().unwrap() {
        kinds.push(raw.kind);
    }
    assert_eq!(
        kinds,
        vec![
            kind::ROOM_BROADCAST,
            kind::DIRECTED_DATA,
            kind::GAME_DATA,
            kind::SET_PLAYER_DATA,
            kind::SET_PLAYER_MODE,
            kind::RESET_GAME,
            kind::GAME_PLAYER_LIST,
            kind::GAME_PLAYER_TEAMS,
            kind::START_GAME,
            kind::RECORDING_STREAM_HEADER,
            kind::RECORDING_STREAM_COMMAND,
            kind::RECORDING_STREAM_END,
            kind::GAME_SCORE,
            kind::REMOVE_GAME,
            kind::LOGOUT,
        ]
    );
}

#[test]
fn host_topology_enforces_lan_vs_metaserver_flag() {
    let mut lan = HostTopology::new(4, Vec::new());
    let lan_peer = lan.accept().unwrap();
    let mut meta_player = PlayerData::new(b"MetaJoiner", b"Team", [0; 8]);
    meta_player.metaserver = 1;
    let meta_req = Body::JoinRequest {
        name: b"MetaJoiner".to_vec(),
        password: Vec::new(),
        player_data: meta_player.to_bytes().to_vec(),
    };
    assert_eq!(
        lan.join_request(lan_peer, &meta_req),
        Err(Denial::NotOnMetaserver)
    );

    let mut meta = HostTopology::new_with_metaserver(4, Vec::new(), true);
    let p1 = meta.accept().unwrap();
    let lan_player = PlayerData::new(b"LanJoiner", b"Team", [0; 8]);
    let lan_req = Body::JoinRequest {
        name: b"LanJoiner".to_vec(),
        password: Vec::new(),
        player_data: lan_player.to_bytes().to_vec(),
    };
    assert_eq!(meta.join_request(p1, &lan_req), Err(Denial::MetaserverOnly));
    assert_eq!(
        Denial::MetaserverOnly.body(),
        Body::JoinDenied {
            reason: b"Game only accepting players via metaserver".to_vec(),
            error: None,
        }
    );

    let p2 = meta.accept().unwrap();
    assert!(meta.join_request(p2, &meta_req).is_ok());
}

#[test]
fn no_greeting_metaserver_host_and_joiner_handshake_and_checksum_check() {
    let desc = sample_game_description();
    let mut host_player = PlayerData::new(b"Host", b"Team", [0; 8]);
    host_player.metaserver = 1;
    host_player.metaserver_id = 10;
    let mut host = Host::new_with_mode(
        HostOptions {
            player: JoinRequest {
                name: b"Host".to_vec(),
                password: Vec::new(),
                player: host_player,
            },
            password: Vec::new(),
            description: desc.clone(),
        },
        HostMode::METASERVER,
        0,
        0,
    );
    assert!(!host.use_greeting());
    assert!(host.on_metaserver());
    host.poll(0);

    let peer_id = host.accept().unwrap();
    // No 2-byte greeting queued on metaserver host.
    assert!(host.peek_outgoing(peer_id).is_empty());

    let mut join_player = PlayerData::new(b"Joiner", b"Team", [0; 8]);
    join_player.metaserver = 1;
    join_player.metaserver_id = 20;
    let mut joiner = Joiner::new_with_greeting(
        GameKind::Myth2,
        JoinRequest {
            name: b"Joiner".to_vec(),
            password: Vec::new(),
            player: join_player,
        },
        0,
        0,
        false,
    );
    assert!(!joiner.use_greeting());
    joiner.set_expected_foundation_checksum(Some(desc.foundation_checksum));

    // Byte 0 of joiner outgoing must be 0x80 0x00 (JOIN_REQUEST header), not a 2-byte UDP greeting.
    let join_bytes = joiner.take_outgoing();
    assert_eq!(&join_bytes[..2], &[0x80, 0x00]);

    host.receive(peer_id, &join_bytes);
    host.poll(10);
    let host_events = host.take_events();
    assert!(host_events.iter().any(|e| matches!(
        e,
        HostEvent::Joined { id, name } if *id == peer_id && name == b"Joiner"
    )));

    joiner.receive(&host.take_outgoing(peer_id));
    let join_events = joiner.poll(10);
    assert!(
        join_events
            .iter()
            .any(|e| matches!(e, Event::Joined { id } if *id == peer_id))
    );
    assert!(!join_events.iter().any(|e| matches!(e, Event::Greeting(_))));
    assert_eq!(joiner.description_check(), Some(Ok(())));

    // Mismatched foundation checksum fails check.
    joiner.set_expected_foundation_checksum(Some(0x1111_2222));
    assert_eq!(
        joiner.description_check(),
        Some(Err(InvalidGame::FoundationChecksum {
            expected: 0x1111_2222,
            actual: desc.foundation_checksum,
        }))
    );
    assert_eq!(check_as_with_checksum(GameKind::Myth2, &desc, None), Ok(()));
}

#[test]
fn host_accept_outbound_peer_reverse_connect_over_loopback() {
    let desc = sample_game_description();
    let mut host_player = PlayerData::new(b"Host", b"Team", [0; 8]);
    host_player.metaserver = 1;
    let mut host_ep = Endpoint::host_at_with_mode(
        SocketAddr::from(([127, 0, 0, 1], 0)),
        HostOptions {
            player: JoinRequest {
                name: b"Host".to_vec(),
                password: Vec::new(),
                player: host_player,
            },
            password: Vec::new(),
            description: desc.clone(),
        },
        HostMode::METASERVER,
        0,
    )
    .unwrap();
    host_ep.poll(0);

    // Simulate a reverse-connect listener waiting for the host's outbound TCP connection.
    let proxy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();

    let outbound = Connection::connect_outbound_host_peer(proxy_addr, Duration::from_secs(2))
        .expect("outbound tcp connect");
    let peer_id = host_ep
        .accept_outbound_peer(outbound)
        .expect("host accepted outbound peer");

    let (join_stream, _) = proxy_listener.accept().unwrap();
    let mut join_conn = Connection::accepted_with_greeting(join_stream, 0, false).unwrap();

    let mut join_player = PlayerData::new(b"NatJoiner", b"Team", [0; 8]);
    join_player.metaserver = 1;
    let mut joiner = Joiner::new_with_greeting(
        GameKind::Myth2,
        JoinRequest {
            name: b"NatJoiner".to_vec(),
            password: Vec::new(),
            player: join_player,
        },
        0,
        0,
        false,
    );
    join_conn.queue(&joiner.take_outgoing());
    join_conn.flush();

    let mut joined = false;
    let mut got_description = false;
    for step in 1..=100 {
        let now = step * 10;
        host_ep.poll(now);
        let mut incoming = Vec::new();
        join_conn.read(&mut incoming);
        if !incoming.is_empty() {
            joiner.receive(&incoming);
        }
        for ev in joiner.poll(now) {
            match ev {
                Event::Joined { id } if id == peer_id => joined = true,
                Event::Description(d) if d.foundation_checksum == desc.foundation_checksum => {
                    got_description = true;
                }
                _ => {}
            }
        }
        let out = joiner.take_outgoing();
        if !out.is_empty() {
            join_conn.queue(&out);
            join_conn.flush();
        }
        if joined && got_description {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(joined, "reverse-connected peer did not finish join");
    assert!(
        got_description,
        "reverse-connected peer did not receive description"
    );
    host_ep.leave();
}

#[test]
fn metaserver_client_guest_login_room_switch_and_deltas() {
    let cfg = LoginConfig {
        login_host: "meta.example.invalid".to_string(),
        login_port: 6321,
        login: b"Guest".to_vec(),
        password: Vec::new(),
        guest: true,
        update_appearance: false,
        player_data: sample_player_data(),
        language: 0,
        game_kind: mandrake_net::game_kind::GameKind::Myth2,
    };
    let client_dh = DhKeyPair::from_private_lanes([111, 222, 333, 444]);
    let login_dh = DhKeyPair::from_private_lanes([555, 666, 777, 888]);
    let mut client = MetaserverClient::with_keypair(cfg, client_dh, 0);

    let mut login_split = FrameSplitter::new();
    login_split.push(&client.take_outgoing());
    let client_pub =
        match MetaserverPacket::decode_raw(&login_split.next_frame().unwrap().unwrap()).unwrap() {
            MetaserverPacket::SessionKey(k) => k,
            other => panic!("expected SessionKey, got {other:?}"),
        };
    let login_key = login_dh.derive_session_key(&client_pub);
    login_split.set_session_key(Some(login_key));
    client.receive(
        &MetaserverPacket::SessionKey(login_dh.public_key)
            .encode(None)
            .unwrap(),
    );
    client.poll(10);

    login_split.push(&client.take_outgoing());
    match MetaserverPacket::decode_raw(&login_split.next_frame().unwrap().unwrap()).unwrap() {
        MetaserverPacket::Login(req) => {
            assert_eq!(req.user_id, -1);
            assert_eq!(req.max_authentication_type, 2);
        }
        other => panic!("expected guest Login, got {other:?}"),
    }

    // Some metaservers challenge guests as well and wait for an answer: it is an empty password.
    client.receive(
        &MetaserverPacket::PasswordChallenge {
            auth_type: 0,
            salt: [0; 16],
        }
        .encode(Some(&login_key))
        .unwrap(),
    );
    client.poll(15);
    login_split.push(&client.take_outgoing());
    assert_eq!(
        MetaserverPacket::decode_raw(&login_split.next_frame().unwrap().unwrap()).unwrap(),
        MetaserverPacket::PasswordResponse(vec![0; 16])
    );

    // Others go straight to version check -> LoginSuccessful.
    client.receive(
        &MetaserverPacket::VersionCheckRequest
            .encode(Some(&login_key))
            .unwrap(),
    );
    client.poll(20);
    login_split.push(&client.take_outgoing());
    assert!(matches!(
        MetaserverPacket::decode_raw(&login_split.next_frame().unwrap().unwrap()).unwrap(),
        MetaserverPacket::VersionControl { .. }
    ));

    client.receive(
        &MetaserverPacket::LoginSuccessful {
            user_id: 9001,
            order_id: 0,
            unused: 0,
            token: [0x33; 32],
        }
        .encode(Some(&login_key))
        .unwrap(),
    );
    let room_a = RoomInfo {
        room_id: 1,
        player_count: 1,
        host_ip: 0,
        port: 6322,
        game_count: 0,
        room_type: 0,
        room_flags: 0,
        unused: [0; 4],
    };
    let room_b = RoomInfo {
        room_id: 2,
        player_count: 2,
        host_ip: u32::from_be_bytes([127, 0, 0, 1]),
        port: 6323,
        game_count: 1,
        room_type: 1,
        room_flags: 3,
        unused: [0; 4],
    };
    client.receive(
        &MetaserverPacket::RoomList(vec![room_a, room_b])
            .encode(Some(&login_key))
            .unwrap(),
    );
    let evs = client.poll(30);
    assert!(evs.contains(&MetaserverEvent::RoomList(vec![room_a, room_b])));

    // Connect room 1 (host_ip == 0 reuses login host).
    let room_client_dh = DhKeyPair::from_private_lanes([11, 22, 33, 44]);
    let room_dh = DhKeyPair::from_private_lanes([55, 66, 77, 88]);
    let target = client
        .connect_room_with_keypair(1, room_client_dh, 40)
        .expect("room 1 target");
    assert_eq!(target.host, "meta.example.invalid");
    assert_eq!(target.port, 6322);

    let mut room_split = FrameSplitter::new();
    room_split.push(&client.take_outgoing());
    let cpub =
        match MetaserverPacket::decode_raw(&room_split.next_frame().unwrap().unwrap()).unwrap() {
            MetaserverPacket::SessionKey(k) => k,
            other => panic!("expected SessionKey, got {other:?}"),
        };
    let room_key = room_dh.derive_session_key(&cpub);
    room_split.set_session_key(Some(room_key));
    client.receive(
        &MetaserverPacket::SessionKey(room_dh.public_key)
            .encode(None)
            .unwrap(),
    );
    client.poll(50);
    let _ = client.take_outgoing();
    client.receive(
        &MetaserverPacket::RoomLoginSuccessful {
            user_id: 9001,
            unused: 0,
            max_players_per_room: 64,
            extra: Vec::new(),
        }
        .encode(Some(&room_key))
        .unwrap(),
    );
    client.receive(
        &MetaserverPacket::Message {
            code: message_code::ROOM_LOGIN_OK,
            text: Vec::new(),
        }
        .encode(Some(&room_key))
        .unwrap(),
    );
    client.poll(60);
    assert_eq!(client.phase(), ClientPhase::InRoom { room_id: 1 });

    // Test player add, change, delete deltas.
    let pd_raw = sample_player_data().to_bytes();
    let p_add = PlayerListEntry {
        aux: PlayerAuxData {
            verb: verb::ADD,
            flags: 0,
            ranking: 5,
            player_id: 100,
            room_id: 1,
            caste_icon: 2,
            player_data_length: pd_raw.len() as u16,
            order_id: 0,
            unused: 0,
        },
        raw_data: pd_raw,
    };
    client.receive(
        &MetaserverPacket::PlayerList(vec![p_add.clone()])
            .encode(Some(&room_key))
            .unwrap(),
    );
    client.poll(70);
    assert_eq!(client.players().len(), 1);
    assert_eq!(client.players()[&100].aux.ranking, 5);

    let mut p_chg = p_add.clone();
    p_chg.aux.verb = verb::CHANGE;
    p_chg.aux.ranking = 9;
    client.receive(
        &MetaserverPacket::PlayerList(vec![p_chg])
            .encode(Some(&room_key))
            .unwrap(),
    );
    client.poll(80);
    assert_eq!(client.players().len(), 1);
    assert_eq!(client.players()[&100].aux.ranking, 9);

    let mut p_del = p_add;
    p_del.aux.verb = verb::DELETE;
    client.receive(
        &MetaserverPacket::PlayerList(vec![p_del])
            .encode(Some(&room_key))
            .unwrap(),
    );
    client.poll(90);
    assert!(client.players().is_empty());

    // Test game add & delete deltas.
    let gb_raw =
        MetaserverGameBlob::from_game_description(&sample_game_description(), 1).to_bytes();
    let g_add = GameListEntry {
        aux: GameAuxData {
            game_id: 500,
            host_ip: u32::from_be_bytes([127, 0, 0, 1]),
            port: 3453,
            verb: verb::ADD as u8,
            game_version: 0,
            seconds_remaining: 300,
            creating_player_id: 101,
            game_data_length: gb_raw.len() as u16,
            unused_16: [0; 2],
            unused_18: [0; 8],
        },
        raw_data: gb_raw,
    };
    client.receive(
        &MetaserverPacket::GameList(vec![g_add.clone()])
            .encode(Some(&room_key))
            .unwrap(),
    );
    client.poll(100);
    assert_eq!(client.games().len(), 1);

    let mut g_del = g_add;
    g_del.aux.verb = verb::DELETE as u8;
    client.receive(
        &MetaserverPacket::GameList(vec![g_del])
            .encode(Some(&room_key))
            .unwrap(),
    );
    client.poll(110);
    assert!(client.games().is_empty());

    // UpdatePlayerInfo truncates combined payload to 0x1b0 bytes.
    let raw_update = MetaserverPacket::UpdatePlayerInfo {
        city: b"City".to_vec(),
        state: b"ST".to_vec(),
        country: b"Country".to_vec(),
        quote: vec![b'X'; 0x200],
    }
    .encode(None)
    .unwrap();
    let mut sp = FrameSplitter::new();
    sp.push(&raw_update);
    let frame = sp.next_frame().unwrap().unwrap();
    assert_eq!(frame.body.len(), 0x1b0);
    match MetaserverPacket::decode_raw(&frame).unwrap() {
        MetaserverPacket::UpdatePlayerInfo {
            city,
            state,
            country,
            quote,
        } => {
            assert_eq!(city, b"City");
            assert_eq!(state, b"ST");
            assert_eq!(country, b"Country");
            assert!(quote.len() < 0x1b0);
        }
        other => panic!("expected UpdatePlayerInfo, got {other:?}"),
    }

    // Switching to room 2 returns explicit IPv4 target and enters RoomDhWait { room_id: 2 }.
    let target2 = client
        .connect_room_with_keypair(2, DhKeyPair::from_private_lanes([9, 8, 7, 6]), 120)
        .expect("room 2 target");
    assert_eq!(target2.host, "127.0.0.1");
    assert_eq!(target2.port, 6323);
    assert_eq!(client.phase(), ClientPhase::RoomDhWait { room_id: 2 });
}

#[test]
fn endpoint_join_metaserver_over_loopback() {
    let desc = sample_game_description();
    let mut host_player = PlayerData::new(b"MetaHost", b"Team", [0; 8]);
    host_player.metaserver = 1;
    host_player.metaserver_id = 1;

    let mut host_ep = Endpoint::host_at_with_mode(
        SocketAddr::from(([127, 0, 0, 1], 0)),
        HostOptions {
            player: JoinRequest {
                name: b"MetaHost".to_vec(),
                password: Vec::new(),
                player: host_player,
            },
            password: Vec::new(),
            description: desc.clone(),
        },
        HostMode::METASERVER,
        0,
    )
    .unwrap();
    let addr = host_ep.listen_addr().unwrap();
    host_ep.poll(0);

    let mut join_player = PlayerData::new(b"MetaClient", b"Team", [0; 8]);
    join_player.metaserver = 1;
    join_player.metaserver_id = 2;
    let mut join_ep = Endpoint::join_metaserver(
        addr,
        JoinRequest {
            name: b"MetaClient".to_vec(),
            password: Vec::new(),
            player: join_player,
        },
        Some(desc.foundation_checksum),
        0,
    )
    .unwrap();

    let mut joined = false;
    let mut got_desc = false;
    for step in 1..=100 {
        let now = step * 10;
        host_ep.poll(now);
        for ev in join_ep.poll(now) {
            match ev {
                Event::Joined { .. } => joined = true,
                Event::Description(d) if d.foundation_checksum == desc.foundation_checksum => {
                    got_desc = true;
                }
                _ => {}
            }
        }
        if joined && got_desc {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(joined);
    assert!(got_desc);
    assert_eq!(join_ep.joiner().description_check(), Some(Ok(())));
    join_ep.leave();
    host_ep.leave();
}

#[test]
fn room_info_resolve_host_handles_high_bit_ipv4_and_sentinels() {
    let fallback = "bagrada.net";
    let with_ip = |octets: [u8; 4]| RoomInfo {
        host_ip: u32::from_be_bytes(octets),
        ..RoomInfo::default()
    };

    assert_eq!(
        with_ip([192, 168, 1, 10]).resolve_host(fallback),
        "192.168.1.10"
    );
    assert_eq!(with_ip([128, 0, 0, 1]).resolve_host(fallback), "128.0.0.1");
    assert_eq!(with_ip([10, 0, 0, 5]).resolve_host(fallback), "10.0.0.5");
    assert_eq!(with_ip([0, 0, 0, 0]).resolve_host(fallback), fallback);
    assert_eq!(
        with_ip([255, 255, 255, 255]).resolve_host(fallback),
        fallback
    );
}

#[test]
fn message_code_constants_match_wire_protocol() {
    assert_eq!(message_code::SERVER_DOWN, 1);
    assert_eq!(message_code::OLD_VERSION, 2);
    assert_eq!(message_code::BAD_AUTH, 3);
    assert_eq!(message_code::BAD_PASSWORD, 3);
    assert_eq!(message_code::INVALID_TOKEN, 6);
    assert_eq!(message_code::ROOM_LOGIN_OK, 8);
    assert_eq!(message_code::ALREADY_LOGGED_IN, 12);
    assert_eq!(message_code::ROOM_FULL, 13);
    assert_eq!(message_code::ACCOUNT_LOCKED, 14);
    assert_eq!(message_code::UNSUPPORTED_SERVER, 15);
    assert_eq!(message_code::GUEST_NOT_ALLOWED, 16);
    assert_eq!(message_code::GUEST_NAME_TAKEN, 17);
}

#[test]
fn os_csprng_random_bytes_and_dh_keypairs_vary() {
    use mandrake_net::metaserver::crypto::{fill_random_bytes, random_bytes};

    let a: [u8; 32] = random_bytes();
    let b: [u8; 32] = random_bytes();
    assert_ne!(a, [0u8; 32]);
    assert_ne!(b, [0u8; 32]);
    assert_ne!(a, b);

    let mut buf = [0u8; 64];
    fill_random_bytes(&mut buf);
    assert!(buf.iter().any(|&byte| byte != 0));

    let k1 = DhKeyPair::generate();
    let k2 = DhKeyPair::generate();
    assert_ne!(k1.private_key, k2.private_key);
}

#[test]
fn tfl_login_packet_version_control_and_player_data_wire_parity() {
    use mandrake_net::game_kind::GameKind;
    use mandrake_net::player_data::{
        Appearance, BUILD_NUMBER, GAMEPLAY_VERSION, TFL_BUILD_NUMBER, TFL_PLAYER_VERSION, until_nul,
    };

    let mut appearance = Appearance::read(&[0u8; mandrake_net::player_data::APPEARANCE_SIZE]);
    appearance.field_00 = 3;
    appearance.rank = 4;
    appearance.name = fixed(b"Alric");
    appearance.team_name = fixed(b"Avatara");
    appearance.colors = [1, 2, 3, 4, 5, 6, 7, 8];

    let tfl_pd = MetaserverPlayerData::from_appearance_for_kind(&appearance, false, GameKind::Tfl);
    assert_eq!(tfl_pd.version, TFL_PLAYER_VERSION);
    assert_eq!(tfl_pd.build, 0);
    let tfl_pd_rt = MetaserverPlayerData::read(&tfl_pd.to_bytes()).unwrap();
    assert_eq!(tfl_pd_rt, tfl_pd);

    let m2_pd = MetaserverPlayerData::from_appearance_for_kind(&appearance, true, GameKind::Myth2);
    assert_eq!(m2_pd.version, GAMEPLAY_VERSION);
    assert_eq!(m2_pd.build, BUILD_NUMBER);
    assert_eq!(m2_pd.in_game, 1);

    let tfl_login =
        LoginPacket::new_for_kind(GameKind::Tfl, b"alric", false, true, &tfl_pd.to_bytes());
    assert_eq!(until_nul(&tfl_login.application_name), b"MYTH1");
    let mut encoded = Vec::new();
    tfl_login.write(&mut encoded);
    let decoded = LoginPacket::read(&encoded).unwrap();
    assert_eq!(decoded, tfl_login);

    let m2_login =
        LoginPacket::new_for_kind(GameKind::Myth2, b"alric", false, false, &m2_pd.to_bytes());
    assert_eq!(until_nul(&m2_login.application_name), b"MYTH2");

    let config = LoginConfig {
        login_host: "meta.invalid".to_string(),
        login_port: 6321,
        login: b"alric".to_vec(),
        password: b"secret".to_vec(),
        guest: false,
        update_appearance: false,
        player_data: tfl_pd,
        language: 0,
        game_kind: GameKind::Tfl,
    };
    let client_dh = DhKeyPair::from_private_lanes([11, 22, 33, 44]);
    let server_dh = DhKeyPair::from_private_lanes([55, 66, 77, 88]);
    let mut client = MetaserverClient::with_keypair(config, client_dh, 0);

    let mut srv_split = FrameSplitter::new();
    srv_split.push(&client.take_outgoing());
    let client_pub =
        match MetaserverPacket::decode_raw(&srv_split.next_frame().unwrap().unwrap()).unwrap() {
            MetaserverPacket::SessionKey(k) => k,
            other => panic!("expected SessionKey, got {other:?}"),
        };
    let key = server_dh.derive_session_key(&client_pub);
    srv_split.set_session_key(Some(key));

    client.receive(
        &MetaserverPacket::SessionKey(server_dh.public_key)
            .encode(None)
            .unwrap(),
    );
    client.receive(
        &MetaserverPacket::VersionCheckRequest
            .encode(Some(&key))
            .unwrap(),
    );
    let _ = client.poll(10);

    srv_split.push(&client.take_outgoing());
    let login_pkt =
        MetaserverPacket::decode_raw(&srv_split.next_frame().unwrap().unwrap()).unwrap();
    match login_pkt {
        MetaserverPacket::Login(login) => {
            assert_eq!(until_nul(&login.application_name), b"MYTH1");
            assert_eq!(until_nul(&login.login_name), b"alric");
        }
        other => panic!("expected Login, got {other:?}"),
    }

    let ver_pkt = MetaserverPacket::decode_raw(&srv_split.next_frame().unwrap().unwrap()).unwrap();
    assert_eq!(
        ver_pkt,
        MetaserverPacket::VersionControl {
            protocol_version: PROTOCOL_VERSION,
            game_version: u32::from(TFL_PLAYER_VERSION),
            language: 0,
            build_number: u32::from(TFL_BUILD_NUMBER),
        }
    );
}

#[test]
fn tfl_game_blob_stock15_normalization_and_kind_recognition() {
    use mandrake_net::game_kind::{GameKind, TFL_GAMEPLAY_VERSION};
    use mandrake_net::player_data::TFL_PLAYER_VERSION;
    use mandrake_net::tfl::{self, TflWireMode};

    let params = sample_game_description().parameters;
    let checksums = [0x1841_8fcf, 0x22cb_50e1];

    let stock_desc = tfl::description_with_mode(
        &params,
        checksums,
        b"TFL Stock15",
        b"For Carnage Apply Within",
        false,
        TflWireMode::Stock15,
    );
    assert_eq!(stock_desc.parameters.version, 0);

    let stock_blob =
        MetaserverGameBlob::from_game_description_for_kind(&stock_desc, 3, GameKind::Tfl);
    assert_eq!(stock_blob.parameters.version, u32::from(TFL_PLAYER_VERSION));
    assert_eq!(stock_blob.room_id(), 3);
    assert_eq!(stock_blob.game_kind(), GameKind::Tfl);

    let stock_rt = MetaserverGameBlob::read(&stock_blob.to_bytes()).unwrap();
    assert_eq!(stock_rt.parameters.version, u32::from(TFL_PLAYER_VERSION));
    assert_eq!(stock_rt.game_kind(), GameKind::Tfl);
    let (stock_rt_desc, room_id) = stock_rt.to_game_description();
    assert_eq!(room_id, 3);
    assert_eq!(GameKind::of(&stock_rt_desc), GameKind::Tfl);
    assert_eq!(tfl::archive_checksum(&stock_rt_desc), checksums[0]);
    assert_eq!(stock_rt_desc.field_230, checksums[1]);

    let mandrake_desc = tfl::description_with_mode(
        &params,
        checksums,
        b"TFL Mandrake",
        b"For Carnage Apply Within",
        false,
        TflWireMode::Mandrake,
    );
    let mandrake_blob =
        MetaserverGameBlob::from_game_description_for_kind(&mandrake_desc, 4, GameKind::Tfl);
    assert_eq!(mandrake_blob.parameters.version, TFL_GAMEPLAY_VERSION);
    assert_eq!(mandrake_blob.game_kind(), GameKind::Tfl);

    for v in 0x47e..=0x487 {
        let mut blob = mandrake_blob.clone();
        blob.parameters.version = v;
        assert_eq!(blob.game_kind(), GameKind::Tfl, "version 0x{v:x}");
    }
    for v in [0x47d, 0x488, 0x889] {
        let mut blob = mandrake_blob.clone();
        blob.parameters.version = v;
        assert_eq!(blob.game_kind(), GameKind::Myth2, "version 0x{v:x}");
    }
}

#[test]
fn tfl_host_mode_and_join_as_with_greeting_roundtrip() {
    use mandrake_net::endpoint::{Endpoint, Event, HostMode, HostOptions};
    use mandrake_net::game_kind::{GameKind, TFL_GAMEPLAY_VERSION};
    use mandrake_net::tfl::{self, TflWireMode};
    use std::net::{Ipv4Addr, SocketAddr};

    for wire in [TflWireMode::Mandrake, TflWireMode::Stock15] {
        let mode = HostMode::tfl_metaserver(wire);
        assert_eq!(
            mode,
            HostMode::METASERVER
                .with_kind(GameKind::Tfl)
                .with_tfl_wire(wire)
        );
        assert!(!mode.use_greeting);
        assert!(mode.on_metaserver);
        assert_eq!(mode.kind, Some(GameKind::Tfl));
        assert_eq!(mode.tfl_wire, wire);

        let params = sample_game_description().parameters;
        let desc = tfl::description_with_mode(
            &params,
            [0x1841_8fcf, tfl::NO_PLUGIN],
            b"TFL Meta",
            b"For Carnage Apply Within",
            false,
            wire,
        );
        let mut host_player = PlayerData::new(b"Host", b"Team", [0; 8]);
        host_player.metaserver = 1;
        host_player.metaserver_id = 10;
        let opts = HostOptions {
            player: JoinRequest {
                name: b"Host".to_vec(),
                password: Vec::new(),
                player: host_player,
            },
            password: Vec::new(),
            description: desc,
        };
        let mut host_ep =
            Endpoint::host_at_with_mode(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), opts, mode, 0)
                .unwrap();
        let addr = host_ep.listen_addr().unwrap();

        let mut join_player = PlayerData::new(b"Joiner", b"Team", [0; 8]);
        join_player.metaserver = 1;
        join_player.metaserver_id = 20;
        let mut join_ep = Endpoint::join_as_with_greeting(
            GameKind::Tfl,
            addr,
            JoinRequest {
                name: b"Joiner".to_vec(),
                password: Vec::new(),
                player: join_player,
            },
            0,
            false,
        )
        .unwrap();
        assert!(!join_ep.joiner().use_greeting());

        let mut joined = false;
        let mut got_desc = None;
        for step in 0..100 {
            let now = step * 10;
            let _ = host_ep.poll(now);
            for ev in join_ep.poll(now) {
                match ev {
                    Event::Joined { .. } => joined = true,
                    Event::Description(d) => got_desc = Some(d),
                    _ => {}
                }
            }
            if joined && got_desc.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(joined, "TFL metaserver joiner should join in mode {wire:?}");
        let got_desc = got_desc.expect("TFL metaserver joiner should receive description");
        assert_eq!(got_desc.parameters.version, TFL_GAMEPLAY_VERSION);
        assert_eq!(join_ep.joiner().description_check(), Some(Ok(())));
        join_ep.leave();
        host_ep.leave();
    }
}

#[test]
fn endpoint_join_over_metaserver_sends_no_greeting_and_checks_foundation_checksum() {
    use mandrake_net::endpoint::{Endpoint, Event, HostMode, HostOptions};
    use mandrake_net::lobby::InvalidGame;
    use mandrake_net::transport::ByteStream;
    use std::io::{self, Read, Write};
    use std::net::{Ipv4Addr, SocketAddr, TcpStream};
    use std::sync::{Arc, Mutex};

    #[derive(Debug)]
    struct SpyTcpStream {
        stream: TcpStream,
        written: Arc<Mutex<Vec<u8>>>,
    }

    impl ByteStream for SpyTcpStream {
        fn read(&mut self, out: &mut Vec<u8>) -> io::Result<()> {
            let mut buf = [0u8; 4096];
            loop {
                match self.stream.read(&mut buf) {
                    Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof")),
                    Ok(n) => out.extend_from_slice(&buf[..n]),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                    Err(e) => return Err(e),
                }
            }
        }

        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let n = self.stream.write(bytes)?;
            self.written.lock().unwrap().extend_from_slice(&bytes[..n]);
            Ok(n)
        }

        fn close(&mut self) {
            let _ = self.stream.shutdown(std::net::Shutdown::Both);
        }
    }

    let mut desc = sample_game_description();
    desc.foundation_checksum = 0xdead_beef;
    let mut host_player = PlayerData::new(b"Host", b"Team", [0; 8]);
    host_player.metaserver = 1;
    host_player.metaserver_id = 1;
    let opts = HostOptions {
        player: JoinRequest {
            name: b"Host".to_vec(),
            password: Vec::new(),
            player: host_player,
        },
        password: Vec::new(),
        description: desc,
    };
    let mut host_ep = Endpoint::host_at_with_mode(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        opts,
        HostMode::METASERVER,
        0,
    )
    .unwrap();
    let addr = host_ep.listen_addr().unwrap();

    let run_join = |host_ep: &mut Endpoint, expected: Option<u32>, name: &[u8]| {
        let tcp = TcpStream::connect(addr).unwrap();
        tcp.set_nonblocking(true).unwrap();
        let written = Arc::new(Mutex::new(Vec::new()));
        let spy = SpyTcpStream {
            stream: tcp,
            written: written.clone(),
        };
        let mut p = PlayerData::new(name, b"Team", [0; 8]);
        p.metaserver = 1;
        p.metaserver_id = 2;
        let mut join_ep = Endpoint::join_over_metaserver(
            Box::new(spy),
            JoinRequest {
                name: name.to_vec(),
                password: Vec::new(),
                player: p,
            },
            expected,
            0,
        );
        assert!(!join_ep.joiner().use_greeting());
        assert_eq!(join_ep.joiner().expected_foundation_checksum(), expected);

        let mut joined = false;
        let mut got_desc = false;
        for step in 0..100 {
            let now = step * 10;
            let _ = host_ep.poll(now);
            for ev in join_ep.poll(now) {
                match ev {
                    Event::Joined { .. } => joined = true,
                    Event::Description(_) => got_desc = true,
                    _ => {}
                }
            }
            if joined && got_desc {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let first_bytes = written.lock().unwrap().clone();
        let check = join_ep.joiner().description_check();
        join_ep.leave();
        (joined, got_desc, first_bytes, check)
    };

    let (joined, got_desc, first_bytes, check) = run_join(&mut host_ep, Some(0xdead_beef), b"Good");
    assert!(joined && got_desc);
    assert_eq!(check, Some(Ok(())));
    assert!(first_bytes.len() >= 2);
    assert_ne!(
        &first_bytes[..2],
        &[0, 0],
        "no-greeting ByteStream must not prefix a 2-byte zero UDP port greeting"
    );

    let (joined_bad, got_desc_bad, _, check_bad) =
        run_join(&mut host_ep, Some(0x1111_2222), b"Wrong");
    assert!(joined_bad && got_desc_bad);
    assert_eq!(
        check_bad,
        Some(Err(InvalidGame::FoundationChecksum {
            expected: 0x1111_2222,
            actual: 0xdead_beef,
        }))
    );

    host_ep.leave();
}

#[test]
fn is_private_or_special_ip_rejects_non_global_ipv4_and_ipv6_ranges() {
    use mandrake_net::is_private_or_special_ip;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    let blocked = [
        IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        IpAddr::V4(Ipv4Addr::new(0, 1, 2, 3)),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V4(Ipv4Addr::new(127, 255, 255, 254)),
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(172, 16, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(172, 31, 255, 254)),
        IpAddr::V4(Ipv4Addr::new(192, 168, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
        IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(100, 127, 255, 254)),
        IpAddr::V4(Ipv4Addr::new(192, 0, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)),
        IpAddr::V4(Ipv4Addr::new(192, 88, 99, 1)),
        IpAddr::V4(Ipv4Addr::new(198, 18, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(198, 19, 255, 254)),
        IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1)),
        IpAddr::V4(Ipv4Addr::new(203, 0, 113, 1)),
        IpAddr::V4(Ipv4Addr::new(224, 0, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(240, 0, 0, 1)),
        IpAddr::V4(Ipv4Addr::BROADCAST),
        IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
        IpAddr::V6("ff02::1".parse().unwrap()),
        IpAddr::V6("fc00::1".parse().unwrap()),
        IpAddr::V6("fd12:3456:789a::1".parse().unwrap()),
        IpAddr::V6("fe80::1".parse().unwrap()),
        IpAddr::V6("febf::1".parse().unwrap()),
        IpAddr::V6("fec0::1".parse().unwrap()),
        IpAddr::V6("feff::1".parse().unwrap()),
        IpAddr::V6("2001:db8::1".parse().unwrap()),
        IpAddr::V6("2001::1".parse().unwrap()),
        IpAddr::V6("2001:0:4136:e378:8000:63bf:3fff:fdd2".parse().unwrap()),
        IpAddr::V6("::ffff:127.0.0.1".parse().unwrap()),
        IpAddr::V6("::ffff:10.0.0.1".parse().unwrap()),
        IpAddr::V6("::ffff:93.184.216.34".parse().unwrap()),
        IpAddr::V6("::ffff:0:10.0.0.1".parse().unwrap()),
        IpAddr::V6("::ffff:0:93.184.216.34".parse().unwrap()),
        IpAddr::V6("::127.0.0.1".parse().unwrap()),
        IpAddr::V6("::93.184.216.34".parse().unwrap()),
        IpAddr::V6("64:ff9b::127.0.0.1".parse().unwrap()),
        IpAddr::V6("64:ff9b::93.184.216.34".parse().unwrap()),
        IpAddr::V6("64:ff9b:1::10.0.0.1".parse().unwrap()),
        IpAddr::V6("2002:7f00:0001::1".parse().unwrap()),
        IpAddr::V6("2002:5db8:d822::1".parse().unwrap()),
        IpAddr::V6("100::1".parse().unwrap()),
        IpAddr::V6("2001:2::1".parse().unwrap()),
    ];
    for ip in blocked {
        assert!(
            is_private_or_special_ip(ip),
            "expected {ip} to be rejected as private/special"
        );
    }

    let allowed = [
        IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)),
        IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)),
        IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
        IpAddr::V4(Ipv4Addr::new(100, 63, 255, 255)),
        IpAddr::V4(Ipv4Addr::new(100, 128, 0, 0)),
        IpAddr::V4(Ipv4Addr::new(172, 15, 255, 255)),
        IpAddr::V4(Ipv4Addr::new(172, 32, 0, 0)),
        IpAddr::V4(Ipv4Addr::new(192, 0, 1, 1)),
        IpAddr::V4(Ipv4Addr::new(198, 20, 0, 1)),
        IpAddr::V6("2606:2800:220:1:248:1893:25c8:1946".parse().unwrap()),
        IpAddr::V6("2001:4860:4860::8888".parse().unwrap()),
        IpAddr::V6("2a00:1450:4001:800::200e".parse().unwrap()),
    ];
    for ip in allowed {
        assert!(
            !is_private_or_special_ip(ip),
            "expected global {ip} to be allowed"
        );
    }
}

#[test]
fn frame_splitter_enforces_max_buffer_size_and_enters_terminal_error() {
    use mandrake_net::metaserver::wire::{MAX_BUFFER_SIZE, encode_frame};

    let mut splitter = FrameSplitter::new();
    let keepalive = encode_frame(kind::KEEPALIVE, &[], None).unwrap();
    for _ in 0..((MAX_BUFFER_SIZE / keepalive.len()) + 10) {
        assert!(splitter.try_push(&keepalive).is_ok());
        assert!(splitter.next_frame().unwrap().is_some());
    }
    assert_eq!(splitter.pending(), 0);

    let half = vec![0xAAu8; MAX_BUFFER_SIZE / 2];
    assert!(splitter.try_push(&half).is_ok());
    assert!(splitter.try_push(&half).is_ok());
    assert_eq!(splitter.pending(), MAX_BUFFER_SIZE);

    let err = splitter.try_push(&[0xBB]).unwrap_err();
    assert_eq!(
        err,
        MetaserverWireError::BufferOverflow(MAX_BUFFER_SIZE + 1)
    );
    assert!(splitter.has_failed());
    assert_eq!(splitter.pending(), 0);
    assert_eq!(
        splitter.next_frame(),
        Err(MetaserverWireError::BufferOverflow(MAX_BUFFER_SIZE + 1))
    );

    splitter.push(&[0xCC; 64]);
    assert_eq!(splitter.pending(), 0);
    assert_eq!(
        splitter.next_frame(),
        Err(MetaserverWireError::BufferOverflow(MAX_BUFFER_SIZE + 1))
    );

    splitter.reset();
    assert!(!splitter.has_failed());
    assert!(splitter.try_push(&keepalive).is_ok());
    assert!(splitter.next_frame().unwrap().is_some());
}

#[test]
fn endpoint_join_over_metaserver_as_tfl_sends_client_mark_without_greeting() {
    use mandrake_net::endpoint::{Endpoint, Event, HostMode, HostOptions};
    use mandrake_net::game_kind::{GameKind, TFL_GAMEPLAY_VERSION};
    use mandrake_net::ours::{CLIENT_MARK, SERVER_MARK};
    use mandrake_net::transport::ByteStream;
    use std::io::{self, Read, Write};
    use std::net::{Ipv4Addr, SocketAddr, TcpStream};
    use std::sync::{Arc, Mutex};

    #[derive(Debug)]
    struct SpyTcpStream {
        stream: TcpStream,
        written: Arc<Mutex<Vec<u8>>>,
    }

    impl ByteStream for SpyTcpStream {
        fn read(&mut self, out: &mut Vec<u8>) -> io::Result<()> {
            let mut buf = [0u8; 4096];
            loop {
                match self.stream.read(&mut buf) {
                    Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof")),
                    Ok(n) => out.extend_from_slice(&buf[..n]),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                    Err(e) => return Err(e),
                }
            }
        }

        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let n = self.stream.write(bytes)?;
            self.written.lock().unwrap().extend_from_slice(&bytes[..n]);
            Ok(n)
        }

        fn close(&mut self) {
            let _ = self.stream.shutdown(std::net::Shutdown::Both);
        }
    }

    let mut desc = sample_game_description();
    desc.parameters.version = TFL_GAMEPLAY_VERSION;
    desc.foundation_checksum = 0x55aa_1234;
    let mut host_player = PlayerData::new(b"TflHost", b"Team", [0; 8]);
    host_player.field_22 = SERVER_MARK;
    host_player.metaserver = 1;
    host_player.metaserver_id = 1;
    let opts = HostOptions {
        player: JoinRequest {
            name: b"TflHost".to_vec(),
            password: Vec::new(),
            player: host_player,
        },
        password: Vec::new(),
        description: desc,
    };
    let mut host_ep = Endpoint::host_at_with_mode(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        opts,
        HostMode::METASERVER,
        0,
    )
    .unwrap();
    let addr = host_ep.listen_addr().unwrap();

    let tcp = TcpStream::connect(addr).unwrap();
    tcp.set_nonblocking(true).unwrap();
    let written = Arc::new(Mutex::new(Vec::new()));
    let spy = SpyTcpStream {
        stream: tcp,
        written: written.clone(),
    };
    let mut p = PlayerData::new(b"TflWeb", b"Team", [0; 8]);
    p.metaserver = 1;
    p.metaserver_id = 42;
    let mut join_ep = Endpoint::join_over_metaserver_as(
        GameKind::Tfl,
        Box::new(spy),
        JoinRequest {
            name: b"TflWeb".to_vec(),
            password: Vec::new(),
            player: p,
        },
        Some(0x55aa_1234),
        0,
    );
    assert!(!join_ep.joiner().use_greeting());
    assert_eq!(
        join_ep.joiner().expected_foundation_checksum(),
        Some(0x55aa_1234)
    );

    let mut joined = false;
    let mut got_desc = false;
    for step in 0..100 {
        let now = step * 10;
        let _ = host_ep.poll(now);
        for ev in join_ep.poll(now) {
            match ev {
                Event::Joined { .. } => joined = true,
                Event::Description(_) => got_desc = true,
                _ => {}
            }
        }
        if joined && got_desc {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    assert!(joined && got_desc);
    assert_eq!(join_ep.joiner().description_check(), Some(Ok(())));
    assert!(join_ep.joiner().server_is_ours());
    let first_bytes = written.lock().unwrap().clone();
    assert!(first_bytes.len() >= 2);
    assert_ne!(&first_bytes[..2], &[0, 0]);
    let joined_player = host_ep
        .as_host()
        .unwrap()
        .topology()
        .joined()
        .find(|p| p.id != 0)
        .unwrap();
    assert_eq!(joined_player.data.field_22, CLIENT_MARK);

    join_ep.leave();
    host_ep.leave();
}

#[test]
fn myth3_metaserver_login_player_data_and_version_control() {
    use mandrake_net::game_kind::GameKind;
    use mandrake_net::metaserver::wire::{LoginPacket, PROTOCOL_VERSION};
    use mandrake_net::player_data::{
        Appearance, BUILD_NUMBER, GAMEPLAY_VERSION, M3_BUILD_NUMBER, M3_PLAYER_VERSION,
        TFL_PLAYER_VERSION, fixed, until_nul,
    };

    assert_eq!(M3_PLAYER_VERSION, 0x8c8);
    assert_eq!(M3_BUILD_NUMBER, 4);

    let appearance = Appearance {
        field_00: 3,
        rank: 6,
        name: fixed(b"Connacht"),
        team_name: fixed(b"Heron Guard"),
        colors: [10, 20, 30, 40, 50, 60, 70, 80],
    };

    let m3_pd = MetaserverPlayerData::from_appearance_for_kind(&appearance, false, GameKind::Myth3);
    assert_eq!(m3_pd.version, M3_PLAYER_VERSION);
    assert_eq!(m3_pd.build, M3_BUILD_NUMBER);
    assert_eq!(m3_pd.in_game, 0);
    let m3_pd_rt = MetaserverPlayerData::read(&m3_pd.to_bytes()).unwrap();
    assert_eq!(m3_pd_rt, m3_pd);

    let m2_pd = MetaserverPlayerData::from_appearance_for_kind(&appearance, false, GameKind::Myth2);
    assert_eq!(m2_pd.version, GAMEPLAY_VERSION);
    assert_eq!(m2_pd.build, BUILD_NUMBER);
    let tfl_pd = MetaserverPlayerData::from_appearance_for_kind(&appearance, false, GameKind::Tfl);
    assert_eq!(tfl_pd.version, TFL_PLAYER_VERSION);
    assert_eq!(tfl_pd.build, 0);

    let m3_login =
        LoginPacket::new_for_kind(GameKind::Myth3, b"connacht", false, true, &m3_pd.to_bytes());
    assert_eq!(until_nul(&m3_login.application_name), b"MYTH3");
    assert_eq!(m3_login.application_version, M3_PLAYER_VERSION);
    let mut encoded = Vec::new();
    m3_login.write(&mut encoded);
    let decoded = LoginPacket::read(&encoded).unwrap();
    assert_eq!(decoded, m3_login);

    let m2_login = LoginPacket::new_for_kind(
        GameKind::Myth2,
        b"connacht",
        false,
        false,
        &m2_pd.to_bytes(),
    );
    assert_eq!(until_nul(&m2_login.application_name), b"MYTH2");
    assert_eq!(m2_login.application_version, PROTOCOL_VERSION as u16);

    let tfl_login =
        LoginPacket::new_for_kind(GameKind::Tfl, b"connacht", false, false, &tfl_pd.to_bytes());
    assert_eq!(until_nul(&tfl_login.application_name), b"MYTH1");
    assert_eq!(tfl_login.application_version, PROTOCOL_VERSION as u16);

    let config = LoginConfig {
        login_host: "meta.invalid".to_string(),
        login_port: 6321,
        login: b"connacht".to_vec(),
        password: b"wolfage".to_vec(),
        guest: false,
        update_appearance: true,
        player_data: m3_pd,
        language: 0,
        game_kind: GameKind::Myth3,
    };
    let client_dh = DhKeyPair::from_private_lanes([13, 24, 35, 46]);
    let server_dh = DhKeyPair::from_private_lanes([57, 68, 79, 90]);
    let mut client = MetaserverClient::with_keypair(config, client_dh, 0);

    let mut srv_split = FrameSplitter::new();
    srv_split.push(&client.take_outgoing());
    let client_pub =
        match MetaserverPacket::decode_raw(&srv_split.next_frame().unwrap().unwrap()).unwrap() {
            MetaserverPacket::SessionKey(k) => k,
            other => panic!("expected SessionKey, got {other:?}"),
        };
    let key = server_dh.derive_session_key(&client_pub);
    srv_split.set_session_key(Some(key));

    client.receive(
        &MetaserverPacket::SessionKey(server_dh.public_key)
            .encode(None)
            .unwrap(),
    );
    client.receive(
        &MetaserverPacket::VersionCheckRequest
            .encode(Some(&key))
            .unwrap(),
    );
    let _ = client.poll(10);

    srv_split.push(&client.take_outgoing());
    let login_pkt =
        MetaserverPacket::decode_raw(&srv_split.next_frame().unwrap().unwrap()).unwrap();
    match login_pkt {
        MetaserverPacket::Login(login) => {
            assert_eq!(until_nul(&login.application_name), b"MYTH3");
            assert_eq!(login.application_version, M3_PLAYER_VERSION);
            assert_eq!(until_nul(&login.login_name), b"connacht");
            let pd = MetaserverPlayerData::read(
                &login.player_data[..usize::from(login.player_data_length)],
            )
            .unwrap();
            assert_eq!(pd.version, M3_PLAYER_VERSION);
            assert_eq!(pd.build, M3_BUILD_NUMBER);
        }
        other => panic!("expected Login, got {other:?}"),
    }

    let ver_pkt = MetaserverPacket::decode_raw(&srv_split.next_frame().unwrap().unwrap()).unwrap();
    assert_eq!(
        ver_pkt,
        MetaserverPacket::VersionControl {
            protocol_version: PROTOCOL_VERSION,
            game_version: u32::from(M3_PLAYER_VERSION),
            language: 0,
            build_number: u32::from(M3_BUILD_NUMBER),
        }
    );
}

#[test]
fn myth3_game_blob_preserves_gameplay_version_and_isolates_from_myth2_and_tfl() {
    use mandrake_net::game_description::{Plugin, PluginList};
    use mandrake_net::game_kind::{GameKind, M3_GAMEPLAY_VERSION, TFL_GAMEPLAY_VERSION};
    use mandrake_net::m3;

    let params = sample_game_description().parameters;
    let plugins = PluginList(vec![Plugin {
        checksum: 0x1234_5678,
        name: b"wolf_maps.tag".to_vec(),
        url: b"https://example.invalid/wolf_maps.tag".to_vec(),
    }]);
    let desc = m3::description(
        &params,
        0x8dd8_5b9c,
        plugins.clone(),
        b"Wolf Age Lobby",
        b"For Carnage Apply Within",
        true,
    );
    assert_eq!(desc.parameters.version, M3_GAMEPLAY_VERSION);
    assert_eq!(GameKind::of(&desc), GameKind::Myth3);

    let blob = MetaserverGameBlob::from_game_description_for_kind(&desc, 5, GameKind::Myth3);
    assert_eq!(blob.parameters.version, M3_GAMEPLAY_VERSION);
    assert_eq!(blob.room_id(), 5);
    assert_eq!(blob.game_kind(), GameKind::Myth3);
    assert_eq!(blob.foundation_checksum, 0x8dd8_5b9c);
    assert_eq!(blob.plugins, plugins);

    let rt = MetaserverGameBlob::read(&blob.to_bytes()).unwrap();
    assert_eq!(rt.parameters.version, M3_GAMEPLAY_VERSION);
    assert_eq!(rt.game_kind(), GameKind::Myth3);
    let (rt_desc, room_id) = rt.to_game_description();
    assert_eq!(room_id, 5);
    assert_eq!(GameKind::of(&rt_desc), GameKind::Myth3);
    assert_eq!(rt_desc.foundation_checksum, 0x8dd8_5b9c);
    assert_eq!(rt_desc.plugins, plugins);

    let mut zero_ver = desc.clone();
    zero_ver.parameters.version = 0;
    let normalized =
        MetaserverGameBlob::from_game_description_for_kind(&zero_ver, 2, GameKind::Myth3);
    assert_eq!(normalized.parameters.version, M3_GAMEPLAY_VERSION);
    assert_eq!(normalized.game_kind(), GameKind::Myth3);

    assert_ne!(M3_GAMEPLAY_VERSION, TFL_GAMEPLAY_VERSION);
    assert_eq!(GameKind::of_version(M3_GAMEPLAY_VERSION), GameKind::Myth3);
    assert_eq!(GameKind::of_version(TFL_GAMEPLAY_VERSION), GameKind::Tfl);
    assert_eq!(GameKind::of_version(0x889), GameKind::Myth2);
}

#[test]
fn myth3_host_mode_and_join_as_with_greeting_roundtrip() {
    use mandrake_net::endpoint::{Endpoint, Event, HostMode, HostOptions};
    use mandrake_net::game_description::PluginList;
    use mandrake_net::game_kind::{GameKind, M3_GAMEPLAY_VERSION};
    use mandrake_net::m3;
    use std::net::{Ipv4Addr, SocketAddr};

    let mode = HostMode::METASERVER.with_kind(GameKind::Myth3);
    assert!(!mode.use_greeting);
    assert!(mode.on_metaserver);
    assert_eq!(mode.kind, Some(GameKind::Myth3));

    let params = sample_game_description().parameters;
    let desc = m3::description(
        &params,
        0x8dd8_5b9c,
        PluginList::default(),
        b"M3 Meta",
        b"For Carnage Apply Within",
        false,
    );
    let mut host_player = PlayerData::new(b"M3Host", b"Team", [0; 8]);
    host_player.metaserver = 1;
    host_player.metaserver_id = 10;
    let opts = HostOptions {
        player: JoinRequest {
            name: b"M3Host".to_vec(),
            password: Vec::new(),
            player: host_player,
        },
        password: Vec::new(),
        description: desc,
    };
    let mut host_ep =
        Endpoint::host_at_with_mode(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), opts, mode, 0)
            .unwrap();
    let addr = host_ep.listen_addr().unwrap();

    let mut join_player = PlayerData::new(b"M3Joiner", b"Team", [0; 8]);
    join_player.metaserver = 1;
    join_player.metaserver_id = 20;
    let mut join_ep = Endpoint::join_as_with_greeting(
        GameKind::Myth3,
        addr,
        JoinRequest {
            name: b"M3Joiner".to_vec(),
            password: Vec::new(),
            player: join_player,
        },
        0,
        false,
    )
    .unwrap();
    assert!(!join_ep.joiner().use_greeting());

    let mut joined = false;
    let mut got_desc = None;
    for step in 0..100 {
        let now = step * 10;
        let _ = host_ep.poll(now);
        for ev in join_ep.poll(now) {
            match ev {
                Event::Joined { .. } => joined = true,
                Event::Description(d) => got_desc = Some(d),
                _ => {}
            }
        }
        if joined && got_desc.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(joined, "Myth III metaserver joiner should join");
    let got_desc = got_desc.expect("Myth III metaserver joiner should receive description");
    assert_eq!(got_desc.parameters.version, M3_GAMEPLAY_VERSION);
    assert_eq!(join_ep.joiner().description_check(), Some(Ok(())));
    join_ep.leave();
    host_ep.leave();
}

/// Field offsets as the metaserver reads them (`bungie_net_game_standings`, after the game id).
#[test]
fn game_score_layout_matches_the_metaserver() {
    let player = |team_index, finished, metaserver_id| GameScorePlayer {
        team_index,
        finished,
        time_played: 900,
        metaserver_id,
        ..GameScorePlayer::default()
    };
    let mut score = GameScorePacket {
        game_id: 7,
        game_type: 4,
        game_version: 0x889,
        time_limit: 18_000,
        elapsed_time: 900,
        host_player_id: 101,
        player_count: 3,
        players: vec![player(5, 1, -1), player(5, 1, 202), player(0, 0, 101)],
        ..GameScorePacket::default()
    };
    let result = |team, rank, captain| TeamResult {
        team,
        rank,
        eliminated: team == 0,
        captain,
    };
    // Team 3 has no players, and team 5's captain isn't signed in.
    score.set_teams(vec![
        result(0, 2, Some(101)),
        result(3, 3, None),
        result(5, 1, Some(-1)),
    ]);

    let mut b = Vec::new();
    score.write(&mut b);
    let i16_at = |at: usize| i16::from_be_bytes([b[at], b[at + 1]]);
    let i32_at = |at: usize| i32::from_be_bytes(b[at..at + 4].try_into().unwrap());
    assert_eq!((i32_at(0), i16_at(4), i16_at(6)), (7, 0, 4));
    assert_eq!((i32_at(8), i32_at(12), i32_at(16)), (0x889, 18_000, 900));
    assert_eq!((i32_at(20), i16_at(24), i16_at(26)), (101, 3, 2));
    // Teams: place, captain, valid, eliminated, packed from the first slot.
    let team = |n: usize| {
        let at = 28 + n * 12;
        (i16_at(at), i16_at(at + 2), i16_at(at + 4), i16_at(at + 6))
    };
    assert_eq!(team(0), (0, 1, 1, 0));
    assert_eq!(team(1), (1, 2, 1, 1));
    assert_eq!(team(2), (0, 0, 0, 0));
    // Players: team, finished, time played, ..., metaserver id.
    let player_at = |n: usize| {
        let at = 28 + 16 * 12 + n * 28;
        (i16_at(at), i16_at(at + 2), i32_at(at + 4), i32_at(at + 24))
    };
    assert_eq!(player_at(0), (5, 1, 900, -1));
    assert_eq!(player_at(2), (0, 0, 900, 101));

    assert_eq!(score.team_result(5).unwrap().place, 0);
    assert_eq!(score.team_result(0).unwrap().place, 1);
    assert!(score.team_result(3).is_none());
    score.set_coop_loss();
    assert_eq!(score.teams[0].place, 1);
}

#[test]
fn game_score_bounds_clamp_team_count_and_ignore_padded_players() {
    use mandrake_net::metaserver::wire::{GAME_SCORE_MIN_PLAYERS, GAME_SCORE_TEAMS};

    let mut oversized = GameScorePacket {
        team_count: (GAME_SCORE_TEAMS as u16) + 10,
        ..GameScorePacket::default()
    };
    oversized.teams[0] = GameScoreTeam {
        place: 0,
        valid: 1,
        ..GameScoreTeam::default()
    };
    oversized.teams[GAME_SCORE_TEAMS - 1] = GameScoreTeam {
        place: 3,
        valid: 1,
        ..GameScoreTeam::default()
    };
    oversized.set_coop_loss();
    assert_eq!(oversized.teams[0].place, 1);
    assert_eq!(oversized.teams[GAME_SCORE_TEAMS - 1].place, 3);

    let mut max_teams = GameScorePacket {
        team_count: u16::MAX,
        ..GameScorePacket::default()
    };
    max_teams.set_coop_loss();
    assert!(max_teams.teams.iter().all(|t| t.place == 1));

    let mut wire_score = GameScorePacket {
        player_count: 1,
        team_count: 2,
        players: vec![GameScorePlayer {
            team_index: 2,
            finished: 1,
            metaserver_id: 101,
            ..GameScorePlayer::default()
        }],
        ..GameScorePacket::default()
    };
    wire_score.teams[0] = GameScoreTeam {
        place: 0,
        captain_index: 0,
        valid: 1,
        ..GameScoreTeam::default()
    };
    wire_score.teams[1] = GameScoreTeam {
        place: 1,
        captain_index: 5,
        valid: 1,
        ..GameScoreTeam::default()
    };

    let mut encoded = Vec::new();
    wire_score.write(&mut encoded);
    let decoded = GameScorePacket::read(&encoded).unwrap();
    assert_eq!(decoded.players.len(), GAME_SCORE_MIN_PLAYERS);
    assert_eq!(decoded.player_count, 1);
    assert_eq!(decoded.players[5].team_index, 0);
    assert_eq!(decoded.team_result(2).unwrap().place, 0);
    assert!(
        decoded.team_result(0).is_none(),
        "captain_index >= player_count must not match zero-padded trailing slots"
    );

    let mut short_players = decoded.clone();
    short_players.player_count = 64;
    short_players.players.truncate(1);
    assert_eq!(short_players.team_result(2).unwrap().place, 0);
    assert!(short_players.team_result(0).is_none());

    let mut repacked = decoded;
    repacked.set_teams(vec![
        TeamResult {
            team: 0,
            rank: 0,
            eliminated: false,
            captain: None,
        },
        TeamResult {
            team: 2,
            rank: 1,
            eliminated: false,
            captain: Some(101),
        },
    ]);
    assert_eq!(
        repacked.team_count, 1,
        "set_teams must ignore trailing zero-padded team_index=0 slots past player_count"
    );
    assert!(repacked.team_result(0).is_none());
    assert_eq!(repacked.team_result(2).unwrap().place, 0);

    let inflated_count = GameScorePacket {
        player_count: u16::MAX,
        players: vec![GameScorePlayer {
            team_index: 1,
            finished: 1,
            metaserver_id: 101,
            ..GameScorePlayer::default()
        }],
        ..GameScorePacket::default()
    };
    let mut bounded_raw = Vec::new();
    inflated_count.write(&mut bounded_raw);
    assert_eq!(
        bounded_raw.len(),
        GameScorePacket::FIXED_HEADER_AND_TEAMS + GAME_SCORE_MIN_PLAYERS * GameScorePlayer::SIZE
    );
    assert!(encode_frame(kind::GAME_SCORE, &bounded_raw, None).is_ok());
}
