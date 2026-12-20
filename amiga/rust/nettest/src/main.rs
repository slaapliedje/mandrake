//! nettest HOST PORT: checks std::net on AmigaOS against `nettest-peer.py` on another machine.
//! TCP: connect, write, read the echo, peek, timeouts, non-blocking WouldBlock. UDP: bind,
//! send_to, recv_from the echo. A TCP listener on the Amiga, connected to itself. Name lookup.
//! Prints one line per check and "nettest: N failed" at the end.

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (Some(host), Some(port)) = (args.get(1), args.get(2).and_then(|p| p.parse::<u16>().ok()))
    else {
        eprintln!("usage: nettest HOST PORT");
        std::process::exit(20);
    };
    let mut failed = 0;
    let mut check = |name: &str, r: Result<String, String>| match r {
        Ok(s) => println!("ok   {name}: {s}"),
        Err(e) => {
            failed += 1;
            println!("FAIL {name}: {e}");
        }
    };
    let e = |e: std::io::Error| format!("{e} ({:?})", e.kind());

    let peer: Option<SocketAddr> = (host.as_str(), port).to_socket_addrs().ok().and_then(|mut a| a.next());
    check("lookup", peer.map(|a| a.to_string()).ok_or("no address".into()));
    let Some(peer) = peer else {
        println!("nettest: {failed} failed");
        return;
    };

    check(
        "tcp echo",
        (|| {
            let mut s = TcpStream::connect_timeout(&peer, Duration::from_secs(5)).map_err(e)?;
            s.set_nodelay(true).map_err(e)?;
            s.set_read_timeout(Some(Duration::from_secs(5))).map_err(e)?;
            s.write_all(b"hello from the amiga\n").map_err(e)?;
            let mut peek = [0u8; 5];
            let n = s.peek(&mut peek).map_err(e)?;
            let mut buf = [0u8; 64];
            let mut got = 0;
            while got < 21 {
                let n = s.read(&mut buf[got..]).map_err(e)?;
                if n == 0 {
                    break;
                }
                got += n;
            }
            let text = String::from_utf8_lossy(&buf[..got]).into_owned();
            if !text.starts_with("hello from the amiga") {
                return Err(format!("echo was {text:?}"));
            }
            Ok(format!("{} bytes back, peeked {n}, local {}, peer {}, nodelay {}, read timeout {:?}",
                got, s.local_addr().map_err(e)?, s.peer_addr().map_err(e)?,
                s.nodelay().map_err(e)?, s.read_timeout().map_err(e)?))
        })(),
    );

    check(
        "tcp read timeout",
        (|| {
            let mut s = TcpStream::connect(peer).map_err(e)?;
            s.set_read_timeout(Some(Duration::from_millis(300))).map_err(e)?;
            let t = Instant::now();
            let mut buf = [0u8; 8];
            match s.read(&mut buf) {
                Err(x) if matches!(x.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    Ok(format!("{:?} after {} ms", x.kind(), t.elapsed().as_millis()))
                }
                other => Err(format!("{other:?}")),
            }
        })(),
    );

    check(
        "tcp non-blocking",
        (|| {
            let mut s = TcpStream::connect(peer).map_err(e)?;
            s.set_nonblocking(true).map_err(e)?;
            let mut buf = [0u8; 8];
            match s.read(&mut buf) {
                Err(x) if x.kind() == ErrorKind::WouldBlock => Ok("WouldBlock".into()),
                other => Err(format!("{other:?}")),
            }
        })(),
    );

    check(
        "udp echo",
        (|| {
            let u = UdpSocket::bind("0.0.0.0:0").map_err(e)?;
            u.set_read_timeout(Some(Duration::from_secs(5))).map_err(e)?;
            u.set_broadcast(true).map_err(e)?;
            u.send_to(b"udp from the amiga", peer).map_err(e)?;
            let mut buf = [0u8; 64];
            let (n, from) = u.recv_from(&mut buf).map_err(e)?;
            if &buf[..n] != b"udp from the amiga" {
                return Err(format!("echo was {:?}", &buf[..n]));
            }
            Ok(format!("{n} bytes from {from}, local {}, broadcast {}", u.local_addr().map_err(e)?,
                u.broadcast().map_err(e)?))
        })(),
    );

    check(
        "tcp listener",
        (|| {
            let l = TcpListener::bind("127.0.0.1:0").map_err(e)?;
            let at = l.local_addr().map_err(e)?;
            let mut c = TcpStream::connect(at).map_err(e)?;
            let (mut a, from) = l.accept().map_err(e)?;
            c.write_all(b"ping").map_err(e)?;
            let mut buf = [0u8; 4];
            a.read_exact(&mut buf).map_err(e)?;
            let mut a2 = a.try_clone().map_err(e)?;
            a2.write_all(b"pong").map_err(e)?;
            c.read_exact(&mut buf).map_err(e)?;
            c.shutdown(std::net::Shutdown::Both).map_err(e)?;
            if &buf != b"pong" {
                return Err(format!("{buf:?}"));
            }
            Ok(format!("listening on {at}, accepted from {from}"))
        })(),
    );

    check(
        "refused",
        match TcpStream::connect_timeout(&"127.0.0.1:1".parse().unwrap(), Duration::from_secs(3)) {
            Err(x) => Ok(format!("{:?}", x.kind())),
            Ok(_) => Err("connected to port 1".into()),
        },
    );

    println!("nettest: {failed} failed");
}
