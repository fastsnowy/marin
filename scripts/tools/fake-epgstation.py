#!/usr/bin/env python3
"""A fake EPGStation for check scripts: lists recordings of one TS file and serves it with Range.

Usage: fake-epgstation.py HOST:PORT TS_FILE THUMB_FILE [COUNT]
"""

import json
import os
import re
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

host, port = sys.argv[1].rsplit(":", 1)
ts_path, thumb_path = sys.argv[2], sys.argv[3]
count = int(sys.argv[4]) if len(sys.argv) > 4 else 3
size = os.path.getsize(ts_path)
start = 1765000000000

records = [
    {
        "id": i + 1,
        "channelId": 1,
        "name": f"リモート番組 #{i + 1}",
        "startAt": start + i * 3600_000,
        "endAt": start + i * 3600_000 + 10_000,
        "thumbnails": [i + 1],
        "videoFiles": [{"id": i + 1, "type": "ts", "size": size}],
    }
    for i in range(count)
]


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        sys.stdout.write("fake-epgstation: " + (fmt % args) + "\n")
        sys.stdout.flush()

    def send_json(self, body):
        data = json.dumps(body).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def send_file(self, path, content_type, head=False):
        total = os.path.getsize(path)
        first, last, status = 0, total - 1, 200
        m = re.match(r"bytes=(\d*)-(\d*)", self.headers.get("Range", ""))
        if m:
            if m.group(1):
                first = int(m.group(1))
                last = min(int(m.group(2)), total - 1) if m.group(2) else total - 1
            else:
                first = max(0, total - int(m.group(2)))
            status = 206
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Length", str(last - first + 1))
        if status == 206:
            self.send_header("Content-Range", f"bytes {first}-{last}/{total}")
        self.end_headers()
        if head:
            return
        with open(path, "rb") as f:
            f.seek(first)
            left = last - first + 1
            while left > 0:
                chunk = f.read(min(left, 1 << 16))
                if not chunk:
                    break
                try:
                    self.wfile.write(chunk)
                except (BrokenPipeError, ConnectionResetError):
                    return
                left -= len(chunk)

    def route(self, head=False):
        path = self.path.split("?", 1)[0]
        if path == "/api/version":
            return self.send_json({"version": "2.10.0"})
        if path == "/api/config":
            return self.send_json({})
        if path == "/api/channels":
            return self.send_json([{"id": 1, "name": "テスト局", "halfWidthName": "テスト局"}])
        if path == "/api/recorded":
            return self.send_json({"records": records, "total": len(records)})
        if path.startswith("/api/thumbnails/"):
            return self.send_file(thumb_path, "image/jpeg", head)
        if path.startswith("/api/videos/"):
            return self.send_file(ts_path, "video/mp2t", head)
        self.send_error(404)

    def do_GET(self):
        self.route()

    def do_HEAD(self):
        self.route(head=True)


ThreadingHTTPServer((host, int(port)), Handler).serve_forever()
