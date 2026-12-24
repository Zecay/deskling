# Privacy

Deskling has no telemetry, no accounts and no ads, and it never contacts the internet itself.

- **Typing along** is off by default. When on, it asks Windows only when the last input happened. It can't see which keys you press and records no text.
- **Local port:** the app listens on `127.0.0.1:47831` so Claude Code can control it. Other computers can't reach it, and connections that don't start with a valid command are closed.
- **AI chat** is off by default. When on, Deskling talks only to a model app on your own PC, and refuses any other address. The model gets your messages, the recent conversation, the buddy's name and the personality you wrote. Conversations are never saved to disk and are forgotten when Deskling closes.
- **Online models:** some model apps also list models that run on their company's servers, like the ones ending in `-cloud` in Ollama. Deskling marks those it recognises as online and never picks them for you. If you pick one, that app sends your messages to its company.
- **Microphone:** Deskling never records you. The microphone button starts Windows' own voice typing, where Microsoft turns your speech into text online. Type instead if you want everything to stay on your PC. The moving line in the talk bar comes from Windows' volume meter, which only says how loud it is.
- **Links:** the download buttons on the AI chat page open a website in your browser.
- **Screen:** it reads window positions so buddies can stand on them. It never reads window contents or takes screenshots.
- **Files:** your choices, including your buddies' names and any monitors you keep them off, are saved in `%APPDATA%\Deskling\settings.json`. Images you import as hats or glasses are copied to the `wear` folder there. If the app crashes, details go to `crash.log` in the same folder and stay there unless you share them.
- **Starting with Windows** is off by default. Turning it on adds one entry for Deskling to your own Windows startup list, and turning it off removes it.
