# Privacy

Deskling has no telemetry, no sign-up and no ads. It only goes online if you connect your own AI account, which is off by default.

- **Typing along** is off by default. When on, it asks Windows only when the last input happened. It can't see which keys you press and records no text.
- **Local port:** the app listens on `127.0.0.1:47831` so Claude Code can control it. Other computers can't reach it, and connections that don't start with a valid command are closed.
- **AI chat** is off by default. When on, it uses a model app on your own PC unless you connect an account. The model gets your messages, the recent conversation, your buddies' names and the personality you wrote. When you talk to everyone, each buddy also gets what the others just answered. Deskling never saves conversations and forgets them when it closes.
- **Your own account:** if you connect Claude, ChatGPT, Gemini, Groq, OpenRouter or another service, everything above goes to that company over the internet, and its own privacy rules and prices apply. Deskling connects to that service only.
- **Keys:** your key is kept in Windows Credential Manager, encrypted for your Windows user, and never in Deskling's settings file. It's only sent to the service it belongs to, over an encrypted connection. Programs running as you can read saved credentials, so remove the key in Studio if you stop using it.
- **Online models:** some model apps also list models that run on their company's servers, like the ones ending in `-cloud` in Ollama. Deskling marks those it recognises as online and never picks them for you. If you pick one, that app sends your messages to its company.
- **Microphone:** it's only on while the microphone button is red, and it turns itself off after 20 quiet seconds. What you say goes to the model on your PC to become text. Your voice only goes to an online service if you connected one that can listen and pressed Allow. Deskling never saves recordings.
- **Links and downloads:** the **Get** buttons open a website in your browser. **Download Gemma 4** tells Ollama to download the model, so Ollama contacts its own servers.
- **Screen:** it reads window positions so buddies can stand on them. It takes a picture of your screen only when you press the eye button or ask a buddy to look, and only after you've allowed it. That's one picture of the screen you're using, with the title of the window in front. It goes to the model that answers and is never saved. Each online service needs its own permission.
- **Files:** your choices, including your buddies' names and any monitors you keep them off, are saved in `%APPDATA%\Deskling\settings.json`. Images you import as hats or glasses are copied to the `wear` folder there. If the app crashes, details go to `crash.log` in the same folder and stay there unless you share them.
- **Starting with Windows** is off by default. Turning it on adds one entry for Deskling to your own Windows startup list, and turning it off removes it.
