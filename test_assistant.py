# /// script
# requires-python = ">=3.11"
# dependencies = ["openai", "httpx", "pillow", "uiautomation", "ddgs"]
# ///
"""Offline self-check against a fake LLM server. Run: uv run --script test_assistant.py"""
import json, os, tempfile, threading
from pathlib import Path
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import openai
import assistant

requests = []


def has_image(body):
    return any(isinstance(m["content"], list) for m in body["messages"])


class FakeLLM(BaseHTTPRequestHandler):
    refuse_images = False

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        requests.append(body)
        if FakeLLM.refuse_images and has_image(body):
            self.send_response(403); self.end_headers()
            return
        wants_search = "search" in str(body["messages"][-1]["content"]) and body["messages"][-1]["role"] == "user"
        if wants_search:
            deltas = [{"tool_calls": [{"index": 0, "id": "c1", "type": "function",
                                       "function": {"name": "web_search", "arguments": '{"que'}}]},
                      {"tool_calls": [{"index": 0, "function": {"arguments": 'ry": "cats"}'}}]}]
        elif body["messages"][-1]["content"] == "say nothing":
            deltas = [{"content": ""}]
        else:
            deltas = [{"content": "Hello "}, {"content": "there"}]
        self.send_response(200); self.send_header("Content-Type", "text/event-stream"); self.end_headers()
        for d in deltas:
            chunk = {"id": "x", "object": "chat.completion.chunk", "created": 0, "model": "m",
                     "choices": [{"index": 0, "delta": d, "finish_reason": None}]}
            self.wfile.write(f"data: {json.dumps(chunk)}\n\n".encode())
        self.wfile.write(b"data: [DONE]\n\n")

    def log_message(self, *_): pass


def start():
    server = ThreadingHTTPServer(("127.0.0.1", 0), FakeLLM)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    os.environ.update(LLM_BASE_URL=f"http://127.0.0.1:{server.server_port}/v1", LLM_MODEL="m", LLM_API_KEY="test")
    return openai.OpenAI(base_url=os.environ["LLM_BASE_URL"], api_key="test", max_retries=0)


def run(client, content):
    out, messages = [], [{"role": "user", "content": content}]
    assistant.answer(client, messages, out.append)
    return "".join(out), messages


if __name__ == "__main__":
    client = start()
    out, messages = run(client, "hi")
    assert out == "Hello there" and messages[-1]["content"] == out
    assert "could not find" in run(client, "say nothing")[0]

    searched = []
    real_search, assistant.web_search = assistant.web_search, lambda a: searched.append(json.loads(a)) or "cat facts"
    out, messages = run(client, "please search")
    assert searched == [{"query": "cats"}], searched
    assert out.endswith("Hello there")
    assert [m["role"] for m in messages] == ["user", "assistant", "tool", "assistant"]
    assistant.web_search = real_search
    assert assistant.web_search("{broken").startswith("Search failed")

    picture = [{"type": "text", "text": "hi"}, {"type": "image_url", "image_url": {"url": "data:,"}}]
    run(client, list(picture))
    assert has_image(requests[-1])
    FakeLLM.refuse_images = True
    out, _ = run(client, list(picture))
    assert out.startswith("Hello there") and "Screenshot blocked" in out and not has_image(requests[-1])

    with tempfile.TemporaryDirectory() as folder:
        assistant.SETTINGS_FILE = Path(folder, "settings.json")
        assert assistant.load_settings()["double_click"] is False
        assistant.SETTINGS_FILE.write_text('{"double_click": true, "unknown": 1}')
        assert assistant.load_settings()["double_click"] is True and "unknown" not in assistant.load_settings()
        for damaged in ("{broken", "[]", "null"):
            assistant.SETTINGS_FILE.write_text(damaged)
            assert assistant.load_settings()["select_text"] is True
    print("All checks passed")
