#!/usr/bin/env python3
"""Exercise an unmodified release updater against staged archives over loopback HTTPS."""

import argparse
import collections
import contextlib
import hashlib
import http.server
import json
import os
from pathlib import Path
import re
import shutil
import socket
import socketserver
import ssl
import subprocess
import sys
import tarfile
import tempfile
import threading
import zipfile

from release_assets import (
    ARCHIVE_EXTENSIONS, CHECKSUM_NAME, MAX_ARCHIVE_BYTES, STABLE_TAG, ValidationError,
    archive_name, checksum_entry, read_manifest,
)
from smoke import isolated_env, run


REPOSITORY = "tokensave-dev/tokensave-cli"
API_HOST = "api.github.com"
DOWNLOAD_HOST = "github.com"
CRATES_HOST = "crates.io"
CRATES_RELEASES = (CRATES_HOST, "/api/v1/crates/tokensave")
RELEASES = f"/repos/{REPOSITORY}/releases"
LATEST = (API_HOST, f"{RELEASES}/latest")
CHUNK_BYTES = 256 * 1024
MAX_EXECUTABLE_BYTES = 512 * 1024 * 1024
SOCKET_TIMEOUT = 5
COMMAND_TIMEOUT = 45
CA_CONFIG = f"""[req]
distinguished_name = dn
[dn]
[root]
basicConstraints = critical,CA:TRUE,pathlen:0
keyUsage = critical,keyCertSign,cRLSign
[leaf]
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature,keyEncipherment
extendedKeyUsage = serverAuth
subjectAltName = DNS:{API_HOST},DNS:{DOWNLOAD_HOST},DNS:{CRATES_HOST}
"""


def sha256(stream):
    digest = hashlib.sha256()
    for chunk in iter(lambda: stream.read(CHUNK_BYTES), b""):
        digest.update(chunk)
    return digest.hexdigest()


class Release:
    def __init__(self, tag, platform, directory):
        self.tag = tag
        self.archive = directory / archive_name(tag, platform)
        self.tag_route = (API_HOST, f"{RELEASES}/tags/{tag}")
        self.archive_route = self.download_route(self.archive.name)
        self.sums_route = self.download_route(CHECKSUM_NAME)
        listing = read_manifest(directory / CHECKSUM_NAME)
        expected_hash, entry_line = checksum_entry(listing, self.archive.name)
        if not 0 < self.archive.stat().st_size <= MAX_ARCHIVE_BYTES:
            raise ValidationError(f"invalid archive size for {self.archive.name}")
        with self.archive.open("rb") as stream:
            if sha256(stream) != expected_hash:
                raise ValidationError(f"staged archive disagrees with {CHECKSUM_NAME}: {self.archive.name}")
        self.sums = listing.encode("utf-8")
        lines = listing.split("\n")
        del lines[entry_line - 1]
        self.sums_without_archive = "\n".join(lines).encode("utf-8")

    def download_route(self, name):
        return (DOWNLOAD_HOST, f"/{REPOSITORY}/releases/download/{self.tag}/{name}")

    def metadata(self, missing=None):
        return json.dumps({
            "tag_name": self.tag, "prerelease": False, "draft": False,
            "assets": [
                {"name": name, "browser_download_url": f"https://{host}{path}"}
                for name, (host, path) in ((self.archive.name, self.archive_route),
                                            (CHECKSUM_NAME, self.sums_route))
                if name != missing
            ],
        }).encode()

    @contextlib.contextmanager
    def executable(self, binary_name):
        # Read only the fixed top-level binary; never extract archive paths.
        if self.archive.suffix == ".zip":
            with zipfile.ZipFile(self.archive) as archive:
                member = archive.getinfo(binary_name)
                if not 0 < member.file_size <= MAX_EXECUTABLE_BYTES or member.is_dir():
                    raise ValueError(f"invalid executable in {self.archive.name}")
                with archive.open(member) as stream:
                    yield stream
        else:
            with tarfile.open(self.archive, "r|gz") as archive:
                member = archive.next()
                if not member or member.name not in (binary_name, f"./{binary_name}") \
                        or not member.isfile() or not 0 < member.size <= MAX_EXECUTABLE_BYTES:
                    raise ValueError(f"invalid executable in {self.archive.name}")
                with archive.extractfile(member) as stream:
                    yield stream


def fixture_command(*args, cwd):
    result = subprocess.run(args, cwd=cwd, stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                            text=True, errors="replace", timeout=COMMAND_TIMEOUT)
    if result.returncode:
        raise RuntimeError(f"{args[0]} failed ({result.returncode}): {result.stdout}")


def make_tls(root):
    openssl = shutil.which("openssl")
    if not openssl and os.name == "nt":
        git_exe = shutil.which("git")
        if git_exe:
            bundled = Path(git_exe).resolve().parents[1] / "usr" / "bin" / "openssl.exe"
            if bundled.is_file():
                openssl = bundled
    if not openssl:
        raise RuntimeError("OpenSSL (or Git for Windows with OpenSSL) is required")
    config = root / "openssl.cnf"
    config.write_text(CA_CONFIG, encoding="ascii")
    ca, ca_key = root / "root.pem", root / "root.key"
    cert, key, csr = root / "server.pem", root / "server.key", root / "server.csr"
    fixture_command(openssl, "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                    "-config", config, "-extensions", "root", "-subj", "/CN=TokenSave upgrade smoke",
                    "-keyout", ca_key, "-out", ca, cwd=root)
    fixture_command(openssl, "req", "-new", "-newkey", "rsa:2048", "-nodes", "-config", config,
                    "-subj", f"/CN={API_HOST}", "-keyout", key, "-out", csr, cwd=root)
    fixture_command(openssl, "x509", "-req", "-days", "1", "-in", csr, "-CA", ca,
                    "-CAkey", ca_key, "-CAcreateserial", "-extfile", config, "-extensions", "leaf",
                    "-out", cert, cwd=root)
    ca_key.unlink()
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(cert, key)
    key.unlink()
    return ca, tls


@contextlib.contextmanager
def trusted_root(ca):
    if sys.platform.startswith("linux"):
        yield {"SSL_CERT_FILE": str(ca)}
        return
    if os.environ.get("GITHUB_ACTIONS") != "true" or \
            os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted":
        raise RuntimeError("trust-store changes require a disposable GitHub-hosted runner")
    # The OS certificate stores use this SHA-1 identifier to locate a cert for removal.
    thumbprint = hashlib.sha1(ssl.PEM_cert_to_DER_cert(ca.read_text(encoding="ascii")),
                             usedforsecurity=False).hexdigest()
    if os.name == "nt":
        try:
            fixture_command("certutil.exe", "-user", "-f", "-addstore", "Root", ca, cwd=ca.parent)
            yield {}
        finally:
            fixture_command("certutil.exe", "-user", "-delstore", "Root", thumbprint, cwd=ca.parent)
    elif sys.platform == "darwin":
        security = ("sudo", "-n", "security")
        keychain = "/Library/Keychains/System.keychain"
        try:
            fixture_command(*security, "add-trusted-cert", "-d", "-r", "trustRoot", "-p", "ssl",
                            "-k", keychain, ca, cwd=ca.parent)
            yield {}
        finally:
            try:
                fixture_command(*security, "remove-trusted-cert", "-d", ca, cwd=ca.parent)
            finally:
                fixture_command(*security, "delete-certificate", "-Z", thumbprint, keychain,
                                cwd=ca.parent)
    else:
        raise RuntimeError(f"unsupported fixture trust platform: {sys.platform}")


class FixtureHandler(http.server.BaseHTTPRequestHandler):
    def log_message(self, _format, *_args):
        # Never log untrusted headers or request lines.
        pass

    def reject(self, status):
        self.server.rejections += 1
        self.send_error(status)

    def handle_one_request(self):
        # Use the stdlib parser and only allow one request per connection.
        super().handle_one_request()
        self.close_connection = True

    def do_CONNECT(self):
        if isinstance(self.connection, ssl.SSLSocket) or \
                self.path not in (f"{API_HOST}:443", f"{DOWNLOAD_HOST}:443", f"{CRATES_HOST}:443") or \
                "Authorization" in self.headers or "Proxy-Authorization" in self.headers:
            self.reject(403)
            return
        self.send_response_only(200, "Connection Established")
        self.end_headers()
        with self.server.open_tunnel(self.connection) as tunnel:
            # No outbound socket: the CONNECT is terminated here.
            tunnel.do_handshake()
            ReleaseRequest(tunnel, self.client_address, self.server, self.path.removesuffix(":443"))


class ReleaseRequest(FixtureHandler):
    def __init__(self, request, address, server, host):
        self.host = host
        super().__init__(request, address, server)

    def do_GET(self):
        route = (self.host, self.path)
        response = self.server.routes.get(route)
        if self.headers.get_all("Host") not in ([self.host], [f"{self.host}:443"]) or response is None:
            self.reject(404)
            return
        if "Authorization" in self.headers or "Proxy-Authorization" in self.headers:
            self.reject(403)
            return
        content_type, body, corrupt = response
        size = body.stat().st_size if isinstance(body, Path) else len(body)
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(size))
        self.send_header("Connection", "close")
        self.end_headers()
        if isinstance(body, Path):
            with body.open("rb") as stream:
                if corrupt:
                    self.wfile.write(bytes([stream.read(1)[0] ^ 1]))
                shutil.copyfileobj(stream, self.wfile, CHUNK_BYTES)
        else:
            self.wfile.write(body)
        self.server.hits[route] += 1


class ReleaseProxy(socketserver.TCPServer):
    def __init__(self, tls, routes):
        self.tls = tls
        self.routes = routes
        self.hits = collections.Counter()
        self.rejections = 0
        self.connection_lock = threading.Lock()
        self.connection = None
        self.closing = False
        super().__init__(("127.0.0.1", 0), FixtureHandler)

    def get_request(self):
        sock, address = super().get_request()
        sock.settimeout(SOCKET_TIMEOUT)
        return sock, address

    def handle_error(self, _request, _address):
        self.rejections += 1
        print(f"HTTPS fixture connection failed: {sys.exc_info()[1]}", file=sys.stderr)

    def process_request(self, request, client_address):
        with self.connection_lock:
            if self.closing:
                self.shutdown_request(request)
                return
            self.connection = request
        try:
            super().process_request(request, client_address)
        finally:
            with self.connection_lock:
                self.connection = None

    def open_tunnel(self, request):
        with self.connection_lock:
            if self.closing:
                raise ConnectionAbortedError("HTTPS fixture is closing")
            self.connection = self.tls.wrap_socket(request, server_side=True,
                                                   do_handshake_on_connect=False)
            return self.connection

    @contextlib.contextmanager
    def running(self):
        worker = threading.Thread(target=self.serve_forever, kwargs={"poll_interval": 0.05})
        worker.start()
        try:
            yield f"http://127.0.0.1:{self.server_address[1]}"
        finally:
            # A peer can hold a socket open by sending occasional bytes. Stop
            # the current read/write before waiting for the server thread.
            with self.connection_lock:
                self.closing = True
                if self.connection is not None:
                    with contextlib.suppress(OSError):
                        self.connection.shutdown(socket.SHUT_RDWR)
            self.shutdown()
            worker.join()


def fixture_routes(previous, candidate, variant, standalone):
    missing = {
        "no-manifest": CHECKSUM_NAME,
        "no-archive": candidate.archive.name,
        "no-archive-auto": candidate.archive.name,
    }.get(variant)
    # Keep latest intact so no-archive exercises the tag lookup's refusal.
    routes = {
        LATEST: ("application/json", candidate.metadata(), False),
        candidate.tag_route: ("application/json", candidate.metadata(missing), False),
    }
    if variant in ("positive", "no-entry", "corrupt"):
        sums = candidate.sums_without_archive if variant == "no-entry" else candidate.sums
        routes[candidate.sums_route] = ("text/plain", sums, False)
    if variant in ("positive", "corrupt"):
        routes[candidate.archive_route] = ("application/octet-stream", candidate.archive,
                                           variant == "corrupt")
    if variant == "no-archive-auto":
        releases = {"versions": [{"num": candidate.tag[1:], "yanked": False}]}
        routes[CRATES_RELEASES] = ("application/json", json.dumps(releases).encode(), False)
    if standalone:
        routes[previous.tag_route] = ("application/json", previous.metadata(), False)
        routes[previous.sums_route] = ("text/plain", previous.sums, False)
        routes[previous.archive_route] = ("application/octet-stream", previous.archive, False)
    return routes


def check_version(output, tag):
    if re.search(rf"(?m)^tokensave {re.escape(tag[1:])}$", output) is None:
        raise RuntimeError(f"expected exact executable version {tag}")


def exercise(root, previous, candidate, binary_name, tls, trust):
    diagnostics = {
        "positive": None,
        "no-manifest": f"release {candidate.tag} publishes no {CHECKSUM_NAME}",
        "no-entry": f"{CHECKSUM_NAME} but it lists no hash for '{candidate.archive.name}'",
        "corrupt": "downloaded archive does not match the SHA256 published for it",
        "no-archive": f"asset '{candidate.archive.name}' is not yet available",
        "no-archive-auto": "Cargo was not found",
    }
    with candidate.executable(binary_name) as stream:
        candidate_hash = sha256(stream)
    for variant, error in diagnostics.items():
        print(f"Upgrade case: {variant}", flush=True)
        case = root / variant
        case.mkdir()
        scratch = case / "tmp"
        scratch.mkdir()
        binary = case / binary_name
        with previous.executable(binary_name) as source, binary.open("xb") as target:
            shutil.copyfileobj(source, target, CHUNK_BYTES)
        binary.chmod(0o700)
        with binary.open("rb") as stream:
            previous_hash = sha256(stream)

        env = {key: value for key, value in isolated_env(case, binary).items()
               if key.upper() in ("SYSTEMROOT", "WINDIR", "SYSTEMDRIVE", "COMSPEC", "HOME",
                                  "USERPROFILE", "APPDATA", "LOCALAPPDATA", "XDG_CONFIG_HOME",
                                  "XDG_DATA_HOME", "XDG_CACHE_HOME", "CARGO_HOME", "RUST_MIN_STACK")
               or key.startswith(("GIT_", "TOKENSAVE_"))}
        env.update(trust, PATH=str(case), CARGO_HOME=str(case / "cargo-home"),
                   TEMP=str(scratch), TMP=str(scratch), TMPDIR=str(scratch))

        def ts(*args, **kwargs):
            return run([binary, *args], cwd=case, env=env, **kwargs)

        check_version(ts("--version"), previous.tag)
        help_output = ts("upgrade", "--help")
        standalone = "--standalone" in help_output
        if variant == "no-archive-auto" and "--source" not in help_output:
            continue
        routes = fixture_routes(previous, candidate, variant, standalone)
        with ReleaseProxy(tls, routes) as server, server.running() as proxy:
            env.update(HTTPS_PROXY=proxy, HTTP_PROXY=proxy, ALL_PROXY=proxy)
            flags = ("--standalone",) if standalone else ()
            if variant == "no-archive" and "--source" in help_output:
                flags += ("--source", "github")
            ts("upgrade", *flags, error=error)
        if server.rejections or server.hits != collections.Counter(routes.keys()):
            raise RuntimeError(f"unexpected fixture traffic in {variant}: {server.hits}, "
                               f"{server.rejections} rejected or failed requests")

        expected_hash, expected_tag = ((previous_hash, previous.tag) if error else
                                       (candidate_hash, candidate.tag))
        with binary.open("rb") as stream:
            if sha256(stream) != expected_hash:
                raise RuntimeError(f"incorrect executable bytes after {variant}")
        check_version(ts("--version"), expected_tag)
        if not error and "Usage:" not in ts("--help"):
            raise RuntimeError("upgraded executable did not display CLI help")


def stable_version(tag):
    if not STABLE_TAG.fullmatch(tag):
        raise argparse.ArgumentTypeError("expected a stable tag vX.Y.Z")
    return tag


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--previous", required=True, type=stable_version)
    parser.add_argument("--candidate", required=True, type=stable_version)
    parser.add_argument("--platform", required=True, choices=ARCHIVE_EXTENSIONS)
    parser.add_argument("--previous-dir", required=True, type=Path)
    parser.add_argument("--candidate-dir", required=True, type=Path)
    args = parser.parse_args()
    if tuple(map(int, args.previous[1:].split("."))) >= tuple(map(int, args.candidate[1:].split("."))):
        parser.error("candidate must be newer than previous")
    binary_name = "tokensave.exe" if args.platform.endswith("-windows") else "tokensave"
    if (os.name == "nt") != binary_name.endswith(".exe"):
        parser.error("platform must use the host executable format")
    sys.stdout.reconfigure(encoding="utf-8", errors="backslashreplace")
    previous = Release(args.previous, args.platform, args.previous_dir)
    candidate = Release(args.candidate, args.platform, args.candidate_dir)
    with tempfile.TemporaryDirectory(prefix="tokensave upgrade smoke ") as directory:
        root = Path(directory).resolve()
        ca, tls = make_tls(root)
        with trusted_root(ca) as trust:
            exercise(root, previous, candidate, binary_name, tls, trust)


if __name__ == "__main__":
    main()
