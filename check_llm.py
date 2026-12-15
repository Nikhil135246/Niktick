# /// script
# requires-python = ">=3.11"
# dependencies = ["openai", "httpx", "pillow", "uiautomation", "ddgs"]
# ///
"""Checks your real LLM: text, image, web search, speed. Run: uv run --script check_llm.py"""
import base64, io, os, time
import openai
from PIL import Image, ImageDraw, ImageFont
import assistant

assistant.load_env()
if not os.environ.get("LLM_API_KEY"):
    raise SystemExit("LLM_API_KEY is empty in .env")
client = openai.OpenAI(base_url=os.environ["LLM_BASE_URL"], api_key=os.environ["LLM_API_KEY"], timeout=60)
image = Image.new("RGB", (500, 160), "white")
ImageDraw.Draw(image).text((20, 40), "PINEAPPLE 42", fill="black", font=ImageFont.truetype("arial.ttf", 60))
data = io.BytesIO()
image.save(data, "JPEG")
url = "data:image/jpeg;base64," + base64.b64encode(data.getvalue()).decode()


def check(name, content, passed):
    messages, out, first, start = [{"role": "user", "content": content}], [], [], time.time()
    def emit(text):
        first or first.append(time.time() - start)
        out.append(text)
    try:
        assistant.answer(client, messages, emit)
        ok = passed("".join(out), messages)
    except openai.OpenAIError as e:
        ok, out = False, [str(e)]
    print(f"{'PASS' if ok else 'FAIL'} {name}: first words {first[0] if first else 0:.1f}s, "
          f"total {time.time() - start:.1f}s | {''.join(out)[:200]!r}")


check("text", "Reply with the word READY.", lambda out, _: "READY" in out.upper())
check("image", [{"type": "text", "text": "What text is in this image?"}, {"type": "image_url", "image_url": {"url": url}}],
      lambda out, _: "PINEAPPLE" in out.upper())
check("web search", "Use web_search to find the latest stable Python version.",
      lambda _, m: any(x["role"] == "tool" and not x["content"].startswith("Search failed") for x in m))
