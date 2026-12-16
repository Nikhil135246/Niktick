# Niktick

Point at anything on your Windows screen and ask AI about it, by voice or text. Lightweight, with free web search and your own LLM.

## Setup

1. Install [uv](https://docs.astral.sh/uv/getting-started/installation/).
2. Copy `.env.example` to `.env` and fill in your LLM server, model and key. Any OpenAI-compatible server with tool calling should work; image support gives better answers.
3. Double-click `start.bat`. The first start downloads the add-ons (about 70 MB). To quit, close the minimised window.

## Use

- **Hold the right mouse button for 1 second** on anything, then speak. It asks when you pause for 2 seconds.
- **Ctrl+Space** opens the same popup for typing.
- **Select text**, then click **Ask**.
- The **gear** in the popup turns the Ask button and automatic mic on or off. Double-click is off by default.
- **Esc** closes the popup.

## Privacy

- Your first question in each popup sends a screenshot of the area around the mouse to the LLM server you set in `.env`. Use an `https` address if you can.
- Voice typing is Windows' own (Win+H). It may send audio to Microsoft when you are online.
- Web searches go to Yahoo, Brave or Bing.

## Checks

```
uv run --script test_assistant.py   # offline, uses a fake LLM
uv run --script check_llm.py        # your real LLM
```
