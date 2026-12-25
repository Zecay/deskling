# Changelog

## 0.12.0 (2026-12-26)

- **AI chat (beta):** talk to your buddies, and they answer in a speech bubble, using a free AI model that runs on your own PC with Ollama or LM Studio. Off by default, in **Studio > AI chat**. It's new and touches a lot of different services, so expect bugs, and please report them.
- A floating talk bar shows who you're talking to, what you asked and their answer, with a few ideas to start from. Drag it by any part to wherever you like, and it opens there next time. Open it with **Ctrl+Alt+Shift+T**, or right-click a buddy and choose **Play > Talk**.
- Speak instead of typing with the microphone button or **Ctrl+Alt+Shift+V**, and keep talking back and forth. Deskling listens by itself, and Gemma 4 turns your voice into text on your own PC. The talk bar can download it for you. Noise like typing isn't mistaken for talking, and when you weren't understood, it asks you to say it again.
- If Ollama is installed but not open, Deskling offers to open it, then answers what you asked.
- Talk to one buddy or all of them: click the picture in the talk bar to choose, or start with a name, like "Pink, come here" or "Everyone, dance".
- Let them look at your screen, only when you ask. It's off until you allow it, takes one picture each time and never saves it.
- Choose which screens they may look at with the tiny arrow next to the eye button. Hold the pointer on the eye to see an outline around the screen they'd look at, or say "look at my left screen" or "look at both screens". A monitor you keep them off is private until you switch it on.
- Ask "where do I click?" and a buddy hops over to the right button with a glowing frame around it. Say "walk me through it" and they show you the next step each time, on whichever screen it is, until you're done. With Claude, ChatGPT and other online services you can also say "highlight the total", and they put the frame around any text or picture on your screen.
- Let them use your PC: ask for "open Edge" or "go in Roblox and play my game", and a buddy opens the app, looks, clicks and types step by step until it's done. Off by default, with a warning when you turn it on. Every screen gets a glowing edge that says who is using your computer, **Esc** stops it right away, and touching your mouse or keyboard pauses it. They ask before they click buttons like Delete, Buy or Send, and command windows and password boxes are off limits.
- When you ask for something you haven't allowed yet, such as looking at your screen, a card in the talk bar offers to turn it on.
- Use your Claude plan instead of an API key: your buddies can talk through your own Claude Code. Type in the talk bar or right in Claude Code's window. This uses a Claude Code feature that's still a preview.
- Connect your own Claude, ChatGPT, Gemini, Groq or OpenRouter account, or any service that works like OpenAI's. Windows stores your key encrypted. If a service is busy or a model was retired, your buddies wait a moment or use another one, and otherwise tell you what's wrong.
- Ask a buddy to dance, do a backflip, draw a heart, start fireworks or come over, and they do it.
- Describe your buddies' personality in your own words. Each one remembers your conversation until Deskling closes.
- Choose which monitors your buddies can use: **Studio > World** shows your screens with the buddies moving on them. Click a screen to keep them off it, along with their bubbles, rockets and other effects, even when there are thousands.
- Buddies now stay on top of full-screen games and videos. Turn off **Studio > World > Show on top of full-screen apps** to hide them there, like before. Clicks always go to the game when it hides the pointer.
- New icons in the menu, in the colour of their section.
- New switch to keep buddies off your windows: turn off **Walk on windows** in **Studio > World**, and they fall past your apps, down to the taskbar.
- With negative gravity, buddies stay upside down while you hold or throw them, and turn over in the air when gravity changes sides.
- Speech bubbles always stay on the screen, all of them. Near the top they hang below the buddy, and they're no longer cut in two between monitors.
- Fixed buddies flickering while they jump, fly or run across the screen.
- A buddy you're holding stays in front of the others, also while someone explodes.
- Buddies no longer block clicks on the taskbar, and they step up onto it when an auto-hidden one slides in.
- Deskling Studio has a new design: pages grouped in the sidebar, settings in cards, one-click personalities, smooth scrolling and a buddy that acts out each page.

## 0.11.0 (2026-12-24)

- Nametags: right-click a buddy and choose **Crew > Name**, or use the new Crew page in Studio. One switch hides them all. **Summon** moved to the menu's Play section to make room.
- Your crew comes back after a restart, with the same names, colors and sizes. You can turn this off on the Crew page.
- Start with Windows, off by default, in **Studio > General**.
- Typed physics numbers are now used exactly as typed after the warning. Before, 50000% gravity became 5000%.
- Fixed buddies never landing with extreme gravity, and disappearing for good with extreme negative friction.
- Deskling now recovers when the graphics driver resets or updates, instead of closing without a word.
- The robot voice goes quiet when the buddies are hidden.

## 0.10.0 (2026-11-23)

- Much lighter on the GPU: the overlay now draws and composites only the parts of the desktop that have something on them.
- New Speech page: write your own list of lines, choose whether they mix with the built-in ones or replace them, and set a line for moments like falling asleep, waking up or being thrown.
- Optional robot voice that reads speech bubbles aloud, off by default. Buddies have their own pitch and can talk over each other.
- Higher Sleepiness now makes buddies doze off on their own, even while you use the PC.
- New installs start with bigger buddies (size 9).
- Studio has a Quit button and a little Clawd as its logo.
- Remove all now silences the robot voice instantly.
- Fixed stars, hearts and other effects staying on screen after they ended.
- Negative gravity: buddies land on the top of the screen and walk around upside down.
- Click any physics number to type your own. Values outside the normal range ask for confirmation first.
- Max speed setting.
- Friction setting. At 0% buddies glide like on ice, and below 0% they speed up as they move, on the ground and in the air.
- Setting to turn collisions between buddies off.
- Fixed forced naps waking up instantly, which left their eyes open.
- Fixed buddies falling off screen when dropped over a visible taskbar. Each monitor now has its own floor.
- Deskling Studio now comes above the buddies while you use it, without covering your other apps, and can still be clicked under a screen-sized buddy. Giant buddies also no longer block a visible taskbar.

## 0.9.0 (2026-11-23)

First public version. Deskling is basically Clawd on your desktop, as an unofficial fan project not affiliated with Anthropic.

- New Rust and GPU engine: up to 200 buddies at 60 fps in one small `.exe`, with no install needed.
- Deskling Studio settings window: colors, patterns, hats, glasses, trails, personality, custom phrases, physics and behaviors.
- Two right-click menus, a radial wheel and a dropdown panel, with themes, accent color, size, opacity and animation speed.
- Unleashed mode removes the limits on crew size, buddy size and physics.
- Import your own images as hats and glasses.
- Remove all buddies from the menu, Studio or a hotkey.
- Glow now follows each buddy's shape.
- Pinned favourites, drag-box group commands, live previews and optional sounds.
- System tray icon and global hotkeys.
- Runs without the Visual C++ Redistributable, and falls back to software drawing on PCs without a usable GPU.
- Local command port now refuses cross-site requests. Typing detection no longer checks individual keys.
