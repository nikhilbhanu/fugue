# /// script
# requires-python = ">=3.11"
# ///
"""Fetch the recordings `NOTICE.md` lists, and their
licence texts, and check each against its sha256. A file already there is only
checked. Exits 1 if one is not what the table says.

    uv run scripts/lab/drum_refs.py <folder>

An address that ends in `#name` is a file inside a zip: only its bytes are
fetched, not the archive's gigabytes.
"""
import hashlib
import io
import pathlib
import re
import sys
import urllib.request
import zipfile

TABLE = pathlib.Path(__file__).resolve().parents[2] / "NOTICE.md"
ROW = re.compile(r"^\| `([^`]+)` \| ([^|]+) \| ([^|]+) \| <([^>]+)> \| `(\w{64})` \|$", re.M)


def rows(drum=None):
    """(file, use, what, address, sha256) of each, or of those under one drum's heading."""
    text = TABLE.read_text()
    return ROW.findall(re.search(rf"^## {drum}$(.*?)(?=^## |\Z)", text, re.M | re.S | re.I)[1] if drum else text)


def get(url, **headers):
    return urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": "curl/8", **headers}))


class Remote(io.RawIOBase):
    """A file on a server that serves ranges, as a file to `zipfile`."""

    def __init__(self, url):
        self.url, self.at = url, 0
        self.size = int(get(url, Range="bytes=0-0").headers["Content-Range"].split("/")[1])

    def seekable(self):
        return True

    def readable(self):
        return True

    def tell(self):
        return self.at

    def seek(self, to, whence=0):
        self.at = to + (0, self.at, self.size)[whence]
        return self.at

    def readinto(self, b):
        n = min(len(b), self.size - self.at)
        if n > 0:
            b[:n] = get(self.url, Range=f"bytes={self.at}-{self.at + n - 1}").read()
            self.at += n
        return max(n, 0)


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    bad = 0
    for name, _, _, url, want in rows():
        to = pathlib.Path(sys.argv[1]) / name
        if not to.is_file():
            to.parent.mkdir(parents=True, exist_ok=True)
            url, _, member = url.partition("#")
            if member:
                data = zipfile.ZipFile(io.BufferedReader(Remote(url), 1 << 16)).read(member)
            else:
                data = get(url).read()
            to.write_bytes(data)
        ok = hashlib.sha256(to.read_bytes()).hexdigest() == want
        bad += not ok
        print("ok  " if ok else "BAD ", name)
    sys.exit(bool(bad))


if __name__ == "__main__":
    main()
