#!/usr/bin/env python3
"""The other end of nettest: TCP and UDP echo on one port (default 34600), for one session."""
import socket, sys, threading

port = int(sys.argv[1]) if len(sys.argv) > 1 else 34600

def tcp():
    s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.bind(("0.0.0.0", port)); s.listen(5)
    while True:
        c, a = s.accept()
        print("tcp from", a, flush=True)
        def echo(c=c):
            with c:
                while (d := c.recv(4096)):
                    c.sendall(d)
        threading.Thread(target=echo, daemon=True).start()

def udp():
    u = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); u.bind(("0.0.0.0", port))
    while True:
        d, a = u.recvfrom(4096); print("udp from", a, d, flush=True); u.sendto(d, a)

threading.Thread(target=tcp, daemon=True).start()
udp()
