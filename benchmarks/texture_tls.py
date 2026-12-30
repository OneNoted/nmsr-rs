import base64
import hashlib
import http.client
import json
import ssl
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


def check():
    skin = Path("/fixture/skin.png").read_bytes()
    path = "/texture/" + hashlib.sha256(skin).hexdigest()
    cape = Path("/fixture/cape.png").read_bytes()
    cape_path = "/texture/" + hashlib.sha256(cape).hexdigest()
    player = "00000000-0000-4000-8000-000000000001"
    second = "00000000-0000-4000-8000-000000000002"
    requests = []
    release = threading.Event()

    class Origin(BaseHTTPRequestHandler):
        def do_GET(self):
            port = self.server.server_port
            requests.append((port, self.path))
            if port == 8081:
                if not release.is_set():
                    release.wait(5)
                    return
                textures = {"SKIN": {"url": "http://textures.minecraft.net" + path}}
                if self.path.endswith(second):
                    textures["CAPE"] = {
                        "url": "http://textures.minecraft.net" + cape_path
                    }
                value = base64.b64encode(json.dumps({"textures": textures}).encode())
                data = json.dumps(
                    {"properties": [{"name": "textures", "value": value.decode()}]}
                ).encode()
            else:
                data = cape if self.path == cape_path else skin
            self.send_response(200)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain("/fixture/cert.pem", "/fixture/key.pem")
    for port in [80, 443, 8081]:
        server = ThreadingHTTPServer(("127.0.0.1", port), Origin)
        if port == 443:
            server.socket = tls.wrap_socket(server.socket, server_side=True)
        threading.Thread(target=server.serve_forever, daemon=True).start()

    conn = http.client.HTTPConnection("127.0.0.1", 8080, timeout=3)
    start = time.monotonic()
    conn.request("GET", "/skin/" + player)
    reply = conn.getresponse()
    assert reply.status == 200 and reply.read().startswith(b"\x89PNG")
    elapsed = time.monotonic() - start
    assert elapsed < 1.1, elapsed
    assert reply.getheader("X-NMSR-Fallback-Reason") == "upstream-unavailable"
    assert reply.getheader("Cache-Control") == "no-store"
    release.set()
    conn.request("GET", "/skin/" + player)
    reply = conn.getresponse()
    assert reply.status == 200 and reply.read() == skin
    assert not reply.getheader("X-NMSR-Fallback")
    profile = (8081, "/session/minecraft/profile/" + player)
    assert requests == [profile, profile, (443, path)], requests
    requests.clear()
    conn.request("GET", "/cape/" + second)
    reply = conn.getresponse()
    assert reply.status == 200 and reply.read() == cape
    assert requests == [
        (8081, "/session/minecraft/profile/" + second),
        (443, cape_path),
    ], requests
    print(
        f"Stalled profile took {elapsed:.3f}s. One HTTPS GET per texture, no HTTP texture GET."
    )


def run(image, tmp):
    from startup import docker, listening, service, skin

    skin(7).save(tmp / "skin.png")
    skin(8).crop((0, 0, 64, 32)).save(tmp / "cape.png")
    subprocess.run(
        [
            "openssl",
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=textures.minecraft.net",
            "-addext",
            "subjectAltName=DNS:textures.minecraft.net",
            "-keyout",
            tmp / "key.pem",
            "-out",
            tmp / "cert.pem",
        ],
        check=True,
    )
    config = tmp / "config.toml"
    config.write_text('[mojank]\nsession_server = "http://127.0.0.1:8081"\n')
    config.chmod(0o644)
    (tmp / "cert.pem").chmod(0o644)
    probe = (
        docker(
            "run",
            "-d",
            "--network",
            "none",
            "--add-host",
            "textures.minecraft.net:127.0.0.1",
            "-v",
            f"{tmp}:/fixture:ro",
            "-v",
            f"{Path(__file__).resolve()}:/check.py:ro",
            sys.argv[2] if len(sys.argv) > 2 else "python:3-alpine",
            "tail",
            "-f",
            "/dev/null",
        )
        .decode()
        .strip()
    )
    try:
        with service(
            image,
            f"container:{probe}",
            "-v",
            f"{config}:/nmsr/config.toml:ro",
            "-v",
            f"{tmp}/cert.pem:/etc/ssl/certs/ca-certificates.crt:ro",
        ) as (container, _):
            listening(container)
            print(
                docker("exec", probe, "python3", "/check.py", "--check")
                .decode()
                .strip()
            )
    finally:
        docker("rm", "-f", probe)


if __name__ == "__main__":
    if sys.argv[1] == "--check":
        check()
    else:
        with tempfile.TemporaryDirectory() as folder:
            run(sys.argv[1], Path(folder))
