"""Stand-in for Mirakurun (PORT) and EPGStation (PORT+1) with a schedule, a logo and a looped TS per service.

fake-mirakurun gives every service the same schedule and stream, which a guide shot cannot use.
Usage: server.py PORT DIR   (DIR holds ts/ and logos/)
"""

import json
import re
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HERE = Path(sys.argv[2])
NEWS, SPORT, DRAMA, MUSIC, VARIETY, ANIME, DOC, HOBBY = 0, 1, 3, 4, 5, 7, 8, 10
# id: (network, service, name, type, channel, key, ts, [(title, minutes, genre)...]); the first slot is on air at start-up.
S = [
    (
        32736,
        1024,
        "マリンテレビ",
        "GR",
        "27",
        1,
        "marin",
        [
            ("灯台守のマリン #8「流れ星をつかまえて」", 30, ANIME),
            ("星をひろう少女 #5", 30, ANIME),
            ("潮騒ニュース23", 30, NEWS),
            ("深夜の港ラジオTV", 60, MUSIC),
            ("空色ステーション #12", 30, ANIME),
            ("岬の天気", 30, NEWS),
        ],
    ),
    (
        32737,
        1032,
        "マリンテレビ2",
        "GR",
        "22",
        2,
        "news",
        [
            ("潮騒ニュース　あすの天気", 60, NEWS),
            ("港の経済レポート", 30, NEWS),
            ("スポーツ波止場", 60, SPORT),
            ("ひと駅さんぽ　岬線", 30, HOBBY),
        ],
    ),
    (
        32738,
        1040,
        "うみねこ放送",
        "GR",
        "25",
        3,
        "harbor",
        [
            ("港町ドキュメント「朝いちばんの漁船」", 60, DOC),
            ("うみねこ食堂「潮風ラーメン」", 30, HOBBY),
            ("ペンギン探偵団 #3", 30, ANIME),
            ("海鳥たちの一年", 60, DOC),
        ],
    ),
    (
        32739,
        1048,
        "みなと放送",
        "GR",
        "24",
        4,
        "kitchen",
        [
            ("うみねこ食堂　傑作選", 30, HOBBY),
            ("連続ドラマ　灯のともる坂道 #6", 60, DRAMA),
            ("みなと寄席", 30, VARIETY),
            ("ほしぞら天文部 #9", 30, ANIME),
        ],
    ),
    (
        32740,
        1056,
        "岬テレビ",
        "GR",
        "21",
        5,
        "train",
        [
            ("各駅停車の旅「海をわたる列車」", 60, HOBBY),
            ("岬クイズ王決定戦", 60, VARIETY),
            ("ナイトニュース岬", 30, NEWS),
            ("くらげの学校 #2", 30, ANIME),
        ],
    ),
    (
        32741,
        1064,
        "なぎさチャンネル",
        "GR",
        "23",
        6,
        "under",
        [
            ("海中散歩", 30, DOC),
            ("なぎさミュージックアワー", 60, MUSIC),
            ("連続ドラマ　汽笛の約束", 60, DRAMA),
            ("あしたの潮位", 30, NEWS),
        ],
    ),
    (
        32742,
        1072,
        "しおかぜTV",
        "GR",
        "28",
        7,
        "harbor",
        [
            ("しおかぜスタジアム　決勝", 90, SPORT),
            ("笑って！しおかぜ亭", 60, VARIETY),
            ("手紙をはこぶ船 #4", 30, ANIME),
        ],
    ),
    (
        4,
        151,
        "BSマリン",
        "BS",
        "BS01_0",
        1,
        "train",
        [("空色ステーション　特別編", 60, ANIME), ("世界の灯台", 60, DOC), ("BS潮騒ニュース", 30, NEWS)],
    ),
    (
        4,
        211,
        "BSしおさい",
        "BS",
        "BS09_0",
        11,
        "under",
        [("海中散歩　4時間スペシャル", 120, DOC), ("しおさい名曲館", 60, MUSIC)],
    ),
    (
        7,
        333,
        "CSみなと",
        "CS",
        "CS8",
        1,
        "kitchen",
        [("うみねこ食堂　一挙放送", 120, HOBBY), ("灯台守のマリン　一挙放送", 120, ANIME)],
    ),
]
DESC = {"灯台守のマリン": "流星群の夜。マリンと黒猫は岬に座り、一瞬だけ強く光る流れ星を待つ。"}
ANCHOR = int(time.time() // 1800 * 1800)
item = lambda s: s[0] * 100000 + s[1]


def programs():
    out = []
    for s in S:
        cycle = sum(m for _, m, _ in s[7]) * 60
        t = ANCHOR - cycle * (3 * 3600 // cycle + 1)
        while t < ANCHOR + 24 * 3600:
            for title, mins, genre in s[7]:
                ev = t // 60 % 65535
                desc = next(
                    (d for k, d in DESC.items() if title.startswith(k)),
                    f"{s[2]}でお送りする「{title.split('　')[0]}」。",
                )
                out.append(
                    {
                        "id": item(s) * 100000 + ev,
                        "eventId": ev,
                        "serviceId": s[1],
                        "networkId": s[0],
                        "startAt": t * 1000,
                        "duration": mins * 60000,
                        "isFree": True,
                        "name": title,
                        "description": desc,
                        "genres": [{"lv1": genre, "lv2": 0, "un1": 15, "un2": 15}],
                        "extended": {"番組内容": desc},
                        "video": {"type": "mpeg2", "resolution": "1080i", "streamContent": 1, "componentType": 179},
                        "audios": [
                            {
                                "componentType": 3,
                                "componentTag": 16,
                                "isMain": True,
                                "samplingRate": 48000,
                                "langs": ["jpn"],
                            }
                        ],
                    }
                )
                t += mins * 60
    return out


def pcr_rate(data):
    first = last = None
    for i in range(0, len(data), 188):
        if data[i + 3] & 0x20 and data[i + 4] >= 7 and data[i + 5] & 0x10:
            b = data[i + 6 : i + 12]
            v = (int.from_bytes(b[:4], "big") << 1 | b[4] >> 7) * 300 + ((b[4] & 1) << 8 | b[5])
            first = first or (i, v)
            last = (i, v)
    return (last[0] - first[0]) * 27e6 / (last[1] - first[1])


TS = {n: (d := (HERE / f"ts/{n}.ts").read_bytes(), pcr_rate(d)) for n in {s[6] for s in S}}


class Base(BaseHTTPRequestHandler):
    def log_message(self, *a):
        print(self.path, flush=True)

    def send(self, body, code=200, kind="application/json"):
        data = body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_response(code)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


class Mirakurun(Base):
    def do_GET(self):
        p = self.path.split("?")[0]
        m = re.fullmatch(r"/api/services/(\d+)/(stream|logo)", p)
        s = m and next((s for s in S if item(s) == int(m[1])), None)
        if p == "/api/services":
            self.send(
                [
                    {
                        "id": item(s),
                        "serviceId": s[1],
                        "networkId": s[0],
                        "name": s[2],
                        "type": 1,
                        "logoId": i,
                        "hasLogoData": True,
                        "remoteControlKeyId": s[5],
                        "epgReady": True,
                        "epgUpdatedAt": ANCHOR * 1000,
                        "channel": {"type": s[3], "channel": s[4]},
                    }
                    for i, s in enumerate(S)
                ]
            )
        elif p == "/api/programs":
            self.send(programs())
        elif p == "/api/tuners":
            self.send(
                [
                    {
                        "index": i,
                        "name": f"tuner-{i}",
                        "types": ["GR", "BS", "CS"],
                        "command": "",
                        "pid": None,
                        "users": [],
                        "isAvailable": True,
                        "isRemote": False,
                        "isFree": True,
                        "isUsing": False,
                        "isFault": False,
                    }
                    for i in range(4)
                ]
            )
        elif s and m[2] == "logo":
            self.send((HERE / f"logos/{s[1]}.png").read_bytes(), kind="image/png")
        elif s:
            self.stream(*TS[s[6]])
        elif p == "/api/events/stream":
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            try:
                self.wfile.write(b"[\n")
                self.wfile.flush()
                time.sleep(1e6)
            except OSError:
                pass
        else:
            self.send({"code": 404}, 404)

    def stream(self, data, rate):
        self.send_response(200)
        self.send_header("Content-Type", "video/MP2T")
        self.end_headers()
        start, sent, pos, n = time.monotonic(), 0, 0, 188 * 64
        try:
            while True:
                piece = data[pos : pos + n]
                self.wfile.write(piece)
                sent += len(piece)
                pos = 0 if pos + n >= len(data) else pos + n
                time.sleep(max(0, start + sent / rate - time.monotonic()))
        except OSError:
            pass


RESERVES = {}


class Epgstation(Base):
    def do_GET(self):
        p = self.path.split("?")[0]
        m = re.fullmatch(r"/api/reserves/(\d+)", p)
        if p == "/api/reserves":
            self.send({"reserves": list(RESERVES.values()), "total": len(RESERVES)})
        elif p == "/api/recorded":
            self.send({"records": [], "total": 0})
        elif p == "/api/channels":
            self.send([])
        elif m and int(m[1]) in RESERVES:
            self.send(RESERVES[int(m[1])])
        else:
            self.send({}, 404)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        i = len(RESERVES) + 1
        pr = next((x for x in programs() if x["id"] == body["programId"]), None)
        RESERVES[i] = {
            "id": i,
            "programId": body["programId"],
            "name": pr["name"] if pr else "",
            "startAt": pr["startAt"] if pr else 0,
            "endAt": pr["startAt"] + pr["duration"] if pr else 0,
        }
        self.send({"reserveId": i}, 201)


if __name__ == "__main__":
    port = int(sys.argv[1])
    threading.Thread(target=ThreadingHTTPServer(("127.0.0.1", port + 1), Epgstation).serve_forever, daemon=True).start()
    srv = ThreadingHTTPServer(("127.0.0.1", port), Mirakurun)
    srv.daemon_threads = True
    srv.serve_forever()
