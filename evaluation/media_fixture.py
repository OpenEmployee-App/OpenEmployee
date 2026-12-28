"""Local processor and synthetic recordings for the browser and installed upgrade checks."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess


class Embeddings(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        transcribe = payload.pop("transcribe", False)
        assert self.path == "/fixture" and set(payload) == {
            "model", "model_revision", "input", "dimensions", "encoding_format"
        }
        batch = [row["type"] for row in payload["input"]]
        self.server.batches.append(batch)
        if __name__ == "__main__":
            print(json.dumps(batch), flush=True)
        rows = [{"index": i, "embedding": [1, 0], "description": "A synthetic sample."}
                for i, _ in enumerate(payload["input"])]
        if transcribe:
            assert transcribe is True and set(batch) == {"audio"} and len(rows) == 6
            for row in rows:
                row["transcript"] = []
            rows[2]["transcript"] = [
                {"start_ms": 125, "end_ms": 895, "text": "Quayside dispatch"},
                {"start_ms": 2050, "end_ms": 4215, "text": "Review Thursday"},
            ]
            rows.reverse()
        data = json.dumps({"model_revision": "coverage-1", "data": rows,
                           "usage": {"total_tokens": 2, "prompt_tokens": 2}}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def generate(run=None):
    def encode(*arguments):
        command = ["-nostdin", "-v", "error", "-threads", "1", *arguments, "pipe:1"]
        if run:
            return run(command)
        tool = Path(os.environ.get("OPENEMPLOYEE_READER_TOOLS", "/")) / "usr/bin/ffmpeg"
        return subprocess.check_output([tool, *command], timeout=60)

    tone = ["-f", "lavfi", "-i", "sine=frequency=512:duration=65"]
    sound = encode(*tone, "-ar", "16000", "-f", "wav")
    video = encode("-f", "lavfi", "-i", "testsrc2=size=96x64:rate=2:duration=12",
                   *tone, "-shortest", "-c:a", "libopus", "-c:v", "libvpx-vp9",
                   "-deadline", "realtime", "-threads", "1", "-f", "webm")
    return [("Audio notes.wav", "audio/wav", sound), ("Site visit.webm", "video/webm", video)]


if __name__ == "__main__":
    # In the disposable API network namespace. No ports on the host.
    with ThreadingHTTPServer(("127.0.0.1", 18726), Embeddings) as model:
        model.batches = []
        print("ready", flush=True)
        model.serve_forever()
