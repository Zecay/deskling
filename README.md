<p align="center"><img src="assets/clawd.png" width="128" alt="Clawd"></p>

<h1 align="center">Deskling</h1>

<p align="center"><b>Basically Clawd, living on your Windows desktop.</b><br>Unofficial fan project, not made by or affiliated with Anthropic.</p>

<p align="center"><a href="https://zecay.dev/download/deskling/"><b>Download for Windows</b></a> · More projects: <a href="https://zecay.dev">zecay.dev</a></p>

Deskling puts Clawd and up to 199 friends on your screen. They walk on your taskbar and windows, pile up, play tag, draw on your screen and get thrown around. Everything is customizable, you can talk to them, and Claude Code can control them.

<!-- Add a GIF demo here: ![Deskling](docs/demo.gif) -->

<p align="center"><img src="docs/screenshots/customized.webp" alt="Six buddies with gradient colors, party hats and shades standing on desktop windows"></p>

<p align="center">
  <img src="docs/screenshots/default.webp" width="49%" alt="Default buddies playing tag on top of windows">
  <img src="docs/screenshots/studio.png" width="49%" alt="Deskling Studio, the Look page">
</p>

- **200 buddies at 60 fps**, drawn on the GPU
- **One small `.exe`** with nothing to install
- **Deskling Studio** to customize looks, personality, physics and the menu
- **Talk to them** by voice or typing, with a free AI model on your own PC or your own Claude, ChatGPT or Gemini account, off by default
- **Private:** no telemetry, no sign-up, and nothing goes online unless you connect your own AI account ([details](PRIVACY.md))

## Install

1. Download [`deskling.exe`](https://github.com/Zecay/deskling/releases/latest/download/deskling.exe) from the [latest release](https://github.com/Zecay/deskling/releases/latest).
2. Double-click it.

It needs Windows 10 or 11. Windows SmartScreen may warn you because the app isn't code-signed yet. Choose **More info**, then **Run anyway**.

To close it, click **Quit** in Deskling Studio, or right-click a buddy and choose **Studio > Quit**. To start it with Windows, turn on **Studio > General > Start with Windows**.

## Play with them

| Do this | What happens |
|---|---|
| Drag | Carry a buddy around |
| Flick and let go | Throw it. It bounces, spins and skids |
| Click | Poke it. Five quick pokes make it angry |
| Rub the pointer over it | Hearts |
| Double-click | Backflip |
| Scroll | Bigger or smaller |
| Right-click | Open the menu |

## The menu

Pick a **radial wheel** or a **dropdown panel** in **Studio > Menu**, then change its theme, color, size, opacity and speed.

- Hover to see where a drawing or prop will land.
- Press **P** or middle-click to pin up to 6 favourites. Shift+arrows reorders them.
- Arrow keys, scroll, Enter and Esc all work.
- **Create > Select** lets you drag a box around buddies and command the whole group.

## Deskling Studio

Open it from the menu, or launch the `.exe` again while it's running.

| Page | What you can change |
|---|---|
| **Look** | Colors, gradients, stripes, spots, hats, glasses, your own imported hat and glasses images, trails, glow |
| **Personality** | Energy, chattiness, curiosity, sleepiness, playfulness, chaos, presets |
| **Speech** | Your own lines, lines for specific moments, optional robot voice |
| **AI chat** | Talk to your buddies, pick the model, connect your own account, describe their personality |
| **Crew** | Add or remove buddies, name them, show or hide nametags, bring the same crew back after a restart |
| **World** | Which monitors they can use, size, gravity, speed, bounce, friction, max speed, collisions, walking on windows, climbing, hanging out, naps, showing on top of full-screen apps |
| **Menu** | Style, theme, accent color, size, opacity, animation speed |
| **General** | Unleashed mode, start with Windows, chatty, type along, pause while the menu is open, sounds |

**Unleashed mode** removes the normal limits: thousands of buddies, giant sizes and extreme physics. Your PC sets the real limit. If it gets too heavy, press **Ctrl+Alt+Shift+R** to remove everyone. With nobody left, click the tray icon to bring a buddy back.

## Talk to them

> **This is a beta.** It's new and works with many different models and services, so there may be a lot of bugs. If something goes wrong, please [open an issue](https://github.com/Zecay/deskling/issues).

1. Install [Ollama](https://ollama.com/download). It's free and runs AI models on your PC.
2. Turn on **Studio > AI chat**. Deskling finds Ollama by itself, and offers to open it when it's closed.
3. Press **Download Gemma 4** (4.6 GB). It can talk, listen and see.

Any other chat model in Ollama or [LM Studio](https://lmstudio.ai/download) works for typing. A small one like Llama 3.2 3B (about 2 GB) is lighter.

<p align="center"><img src="docs/screenshots/talk.png" width="560" alt="The talk bar after asking everyone a question, with an answer from each of three buddies"></p>

Press **Ctrl+Alt+Shift+T** to open the talk bar, or right-click a buddy and choose **Play > Talk**. Drag the bar anywhere you like, and it opens there next time.

- **Speak:** press the microphone button or **Ctrl+Alt+Shift+V** and just talk. A short pause sends it, and it keeps listening for your next line.
- **Pick who:** click the picture on the left to choose one buddy or everyone. Starting with a name works too, like "Pink, come here".
- **Show them your screen:** press the eye button, or ask "what do you see on my screen?". They ask for permission the first time.
- **Pick the screen:** the tiny arrow next to the eye chooses which screens they may look at. Otherwise they look at the one you're using. Asking for "my left screen", "my other monitor" or "both screens" works too. They never look at a monitor you keep them off, unless you switch it on there.
- **Ask where to click:** "where do I click to export this?" puts a glowing frame around the button. "Walk me through it" shows you one step at a time. With Claude, ChatGPT and other online services, "highlight the total" works for any text or picture too. This works best with a strong model, and small ones can point at the wrong thing.

Buddies can also do tricks when you ask, like dancing, drawing a heart or coming over.

### Let them use your PC

Ask for something like "open Edge" or "go in Roblox and play my game", and a buddy does it for you: they look at your screens, open the app, click or type, and look again until it's done. This is **off by default**. The first time you ask, a card asks you to allow it, or you can turn on **May click and type for you** in **Studio > AI chat**.

- **You see it:** the edge of every screen glows, with "Deskling (model name) is using your computer".
- **You stop it:** press **Esc**, or **Stop** in the talk bar. Use your own mouse or keyboard and they pause until you press **Go on**. They also pause after 40 steps or 15 minutes.
- **They ask first** before clicking a button like Delete, Buy or Send, or sending a chat message. They recognise these by name, so in games and drawings, where nothing has a readable name, it's up to the model to ask.
- **Off limits,** also for opening: command windows, Task Manager, the registry, password managers, password boxes, Claude and Deskling itself.

AI makes mistakes, and text on a web page can try to trick it. So stay and watch, and don't use it for money or anything you can't undo. Pictures of every screen you allow go to the model you chose after each step. Each step takes a few seconds, so it's too slow for fast games. Many online games forbid automated play, so check the rules first. It can't click apps that run as administrator.

### Use your own account

In **Studio > AI chat**, set **AI runs on** to **My own account** and pick Claude, ChatGPT, Gemini, Groq, OpenRouter or **Other** for any service that works like OpenAI's. Copy your API key, then press **Paste key**. What you say then goes to that company, which may charge you for it. A Claude or ChatGPT subscription usually doesn't include an API key.

### Use your Claude plan

If you have a Claude plan with [Claude Code](https://code.claude.com/docs/en/setup), you don't need a key. Pick **Claude**, set **Connect with** to **My Claude plan**, then press **Open Claude Code**. It opens in its own window. The first time, it may ask you to sign in, if you trust its folder and if Deskling may connect. Keep that window open while you chat. You can talk to your buddies in the talk bar, which opens once it's connected, or type right in that window. There too they do tricks, look at your screen, highlight things and show you where to click. In the talk bar a walkthrough goes on by itself after each click. In that window you type "next". If you allow it, they can use your PC from there too.

Deskling connects through [channels](https://code.claude.com/docs/en/channels), a Claude Code feature that's still a preview. That's why Claude Code warns that Deskling isn't on its approved list each time. In that window, Claude can only speak for your buddies and look at your screen when you ask. Clicking and typing goes through Deskling, and only after you allow it. Its tools for files and commands and the connectors of your Claude account are switched off. Chatting counts toward your plan's limits.

## Hotkeys

Hold **Ctrl+Alt+Shift** and press:

| Key | Action |
|---|---|
| B | Open the menu |
| H | Hide or show everyone |
| S | Summon everyone to the pointer |
| T | Type to a buddy |
| V | Speak to a buddy |
| C | Clear drawings |
| G | Select a group |
| R | Remove every buddy |

The tray icon also hides or shows everyone on click and opens the menu on right-click.

## Connect Claude Code

Run this once, with the real path to your `.exe`:

```powershell
claude mcp add -s user deskling -- "C:\path\to\deskling.exe" --mcp
```

Claude can then make buddies talk, walk, act, leap, draw, run effects and manage the crew. The app starts itself the first time Claude uses it.

| Tool | What it does |
|---|---|
| `say` | Speech bubble, optionally with an animation |
| `walk` | Walk to the cursor, a side or an x position |
| `act` | Dance, backflip, explode, nap and more |
| `leap` | Jump to a point on screen |
| `draw` | Shapes, text, fire, clouds, lightning, bombs and ledges |
| `turtle` | Draw complex pictures with a small Logo language |
| `fx` | Confetti, fireworks, hearts, sparkles, snow |
| `crew` | Add, remove, resize or name buddies |
| `status` | Where everyone is |

## Build from source

Install [Rust](https://rustup.rs) with the MSVC toolchain, then:

```powershell
cargo test
cargo run --release
```

See [CONTRIBUTING](CONTRIBUTING.md) and the [roadmap](ROADMAP.md).

## License

[MIT](LICENSE) for the code. See [NOTICE](NOTICE.md) for names and characters.
