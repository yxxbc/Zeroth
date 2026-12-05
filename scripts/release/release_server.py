#!/usr/bin/env python3
"""A stand-in for github.com's release pages, so install.sh can be tested
offline against real archives (docs/ops/release.md).

    python3 scripts/release/release_server.py DIST TAG [INSTALLER] [ART]

Serves DIST's files at /releases/download/TAG/<name>, redirects
/releases/latest to /releases/tag/TAG the way GitHub does (the installer and
a stable build's update check both read the tag off that redirect), answers
/releases/tag/TAG with a stub page and the API's release list at
/repos/OWNER/REPO/releases (preview and dev checks read that instead), and —
given INSTALLER, a path to
install.sh — serves it at /install.sh, where `zeroth update` fetches it
from a non-GitHub base (docs/ops/update.md). Given ART, a directory, its
files are served at /art/<name>: where the installer reads its banner
artwork from when ZEROTH_INSTALL_ART_BASE_URL points here, so a preview can
be tested without the network. Binds an ephemeral port on 127.0.0.1 and
prints it on the first line of stdout; the selftest and the smoke suite
point ZEROTH_INSTALL_BASE_URL / ZEROTH_UPDATE_URL at it, and
`scripts/release.sh download --from`.
"""
import http.server
import json
import os
import socketserver
import sys

DIST, TAG = sys.argv[1], sys.argv[2]
INSTALLER = sys.argv[3] if len(sys.argv) > 3 else None
ART = sys.argv[4] if len(sys.argv) > 4 else None


TARGETS = (
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
)


def _asset_names(dist):
    """The release's asset names: DIST's files, plus the archive name TAG
    implies for every target DIST already holds one for. TAG decides the
    archive's name (a stand-in for a release of TAG over a binary packaged
    under another version), and the archive file itself only has to exist for
    the one TAG DIST was packaged as — the others are for checks that resolve
    a version without downloading it."""
    try:
        names = sorted(os.listdir(dist))
    except OSError:
        names = []
    held = tuple(t for t in TARGETS if any(n.endswith(f"-{t}.tar.gz") for n in names))
    implied = [f"zeroth-{TAG}-{t}.tar.gz" for t in held]
    return sorted(set(names) | set(implied) | {"SHA256SUMS"})


# The published release list an early-access channel reads (preview/dev go
# through GitHub's API, not the /releases/latest redirect): one release, this
# TAG, carrying exactly the assets DIST holds. `prerelease` follows the tag's
# own prerelease part, the way a real publication does.
def _releases_json():
    tag = TAG
    bare = tag[1:] if tag.startswith("v") else tag
    return json.dumps([{
        "tag_name": tag,
        "prerelease": "-" in bare,
        "draft": False,
        "assets": [{"name": name} for name in _asset_names(DIST)],
    }]).encode()


def _feed_xml():
    """The Atom feed the update check reads: one entry for TAG, linked to its
    release page the way GitHub writes it. Tags come from the page URL, not
    the title, exactly like the real feed."""
    return (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<feed xmlns="http://www.w3.org/2005/Atom">\n'
        "  <title>Release notes from zeroth</title>\n"
        "  <entry>\n"
        f'    <link rel="alternate" type="text/html" href="/releases/tag/{TAG}"/>\n'
        f"    <title>{TAG}</title>\n"
        "  </entry>\n"
        "</feed>\n"
    ).encode()


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_args):  # quiet
        pass

    def _send(self, status, body=b"", ctype="application/octet-stream", head=False, location=None):
        self.send_response(status)
        if location:
            self.send_header("Location", location)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if not head:
            self.wfile.write(body)

    def _route(self, head):
        path = self.path.split("?", 1)[0]
        # The repo may be addressed with an owner/repo path (the API route
        # needs one), so every page is matched on its tail, not the whole path.
        if path.endswith("/releases/latest"):
            return self._send(302, head=head, location=f"/releases/tag/{TAG}")
        if path.endswith(f"/releases/tag/{TAG}"):
            return self._send(200, b"<html>release</html>", "text/html", head)
        if path.endswith("/releases.atom"):
            return self._send(200, _feed_xml(), "application/atom+xml", head)
        if "/repos/" in path and path.split("?", 1)[0].endswith("/releases"):
            return self._send(200, _releases_json(), "application/json", head)
        if path.endswith("/install.sh") and INSTALLER and os.path.isfile(INSTALLER):
            with open(INSTALLER, "rb") as fh:
                return self._send(200, fh.read(), "text/x-shellscript", head)
        if path.startswith("/art/") and ART:
            name = os.path.basename(path[len("/art/"):])
            full = os.path.join(ART, name)
            if os.path.isfile(full):
                with open(full, "rb") as fh:
                    return self._send(200, fh.read(), "image/png", head)
        prefix = f"/releases/download/{TAG}/"
        if prefix in path:
            name = os.path.basename(path.split(prefix, 1)[1])
            full = os.path.join(DIST, name)
            if os.path.isfile(full):
                with open(full, "rb") as fh:
                    return self._send(200, fh.read(), head=head)
        return self._send(404, b"not found", "text/plain", head)

    def do_GET(self):
        self._route(False)

    def do_HEAD(self):
        self._route(True)


class Server(socketserver.TCPServer):
    allow_reuse_address = True


with Server(("127.0.0.1", 0), Handler) as server:
    print(server.server_address[1], flush=True)
    server.serve_forever()
