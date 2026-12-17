# Niktick

Point at anything on your Windows screen and ask AI about it, by voice or text. It can also open apps and websites, play YouTube videos and set the volume. One small program (under 1 MB) written in Rust, with free web search and your own LLM.

## Setup

1. Install [Rust](https://rustup.rs).
2. Copy `.env.example` to `.env` and fill in your LLM server, model and key. Any OpenAI-compatible server with tool calling should work; image support gives better answers.
3. Double-click `start.bat`. The first start builds the program (about a minute). After that it starts at once.

To quit, open the gear menu in the popup and choose **Quit Niktick**.

## Use

- **Hold the right mouse button for 1 second** on anything, then speak. It asks when you pause for 2 seconds.
- **Ctrl+Space** opens the same popup for typing.
- **Select text**, then click **Ask**.
- **Ask it to do things**: "open YouTube", "play Dandelions at 20% volume", "louder", "pause the music", "open Calculator". It asks first before opening a website you did not name.
- **Tell it about yourself**: "my name is Asha", "I live in Pune", "I prefer Brave". It remembers up to 30 short facts. Say "forget my city", or see and clear everything from the gear.
- The **gear** in the popup turns the Ask button, automatic mic and memory on or off. Double-click is off by default.
- **Esc** closes the popup.

## Privacy

- Your first question in each popup sends a screenshot of the area around the mouse to the LLM server you set in `.env`. Use an `https` address if you can.
- What it remembers is in `memory.json` on your PC, and is sent to your LLM server with each question while memory is on.
- Playing a video sends its name to YouTube.
- Voice typing is Windows' own (Win+H). It may send audio to Microsoft when you are online.
- Web searches go to DuckDuckGo, or Bing if that fails.

## Checks

```
cargo test --release                 # offline, uses a fake LLM
cargo test --release -- --ignored    # live web search, YouTube, app list and volume
```
