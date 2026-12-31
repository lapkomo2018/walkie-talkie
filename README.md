# Walkie-Talkie

Talk through your friends' in-game microphones.

Hold a key and speak, and your voice comes out of the game's voice chat on your friends' PCs. The game thinks that they are talking. It works over the internet, for groups of up to 16 people.

![Hold a key and talk through your friends' mics. The Walkie-Talkie window shows a room with four friends, their pings and their keys](docs/walkie-talkie.png)

- **One key for everyone, or one for each friend.** Choose whose microphone you speak through.
- **Presses push-to-talk for you.** The app knows which game is in front and holds the key of that game while a friend talks.
- **No server to set up, no host PC.** Friends connect to each other. A room lives while anyone is in it.
- **Encrypted voice.** Compressed with Opus. It goes directly between PCs when the routers allow that.
- **Shows who is talking.** A small label over the game, plus the ping to every friend.
- **One small executable.** It installs the virtual microphone by itself and keeps itself up to date.

## Requirements

| | Needs |
|---|---|
| System | Windows 10 or 11, x64 |
| Friends | The app on every PC |
| Game | Voice chat with a choice of microphone. Borderless or windowed mode for the label over the game. |
| Virtual microphone | [VB-CABLE](https://vb-audio.com/Cable/). The app installs it, and Windows asks you to confirm. |

## Quick start

1. Download `walkie-talkie.exe` from [Releases](https://github.com/lapkomo2018/walkie-talkie/releases/latest), or [build it](#build).
2. Open it and confirm the installation of the virtual microphone.
3. Create a room and send the code to your friends. They paste it into their app.
4. In the game, choose the microphone `CABLE Output`. In Discord, keep your real one.
5. Hold `F8` and talk to everyone. Set other keys next to your friends' names.

Your own microphone also reaches the game through the app, so keep it running while you play.
Closing the window hides it to the icon near the clock. To quit, right-click the icon and choose **Exit**.

## Push-to-talk in your games

While a friend talks through you, the app holds the push-to-talk key of the game in front. These games are listed from the start:

| Game | Key | Game | Key |
|---|---|---|---|
| Counter-Strike 2 | `K` | ROB RUN | `T` |
| Dota 2 | `G` | Rust | `V` |
| Project Zomboid | `Left Alt` | VALORANT | `V` |
| PUBG | `T` | | |

- If you changed the key in the game, change it in the app too.
- To add a game, start it and choose it in **Add a game that is running**.
- **Any other game** is the key for games that are not listed. If they use voice activation, leave it empty.
- The key is released only after your friend's last words.

> [!WARNING]
> The app presses keys in software. Some anti-cheats may ignore that or treat it as a violation. Check the rules of your game, or use its voice activation.

## Settings

| Setting | What it does |
|---|---|
| **•••** next to a friend | How loud the friend is in your game, from 0% (muted) to 200% |
| **Lower my voice in the game while a friend talks** | How much of your own voice stays. At 0% the game hears only the friend. If you hold push-to-talk yourself, both are heard. |
| **Show who is talking over the game** | The corner for the label: green for you, yellow for the friends who talk through you |
| **Start with Windows, near the clock** | Has the app always ready |
| **Install updates automatically** | Looks for a new release at the start and every 6 hours, then offers a restart |

The app remembers the room and enters it by itself. A key and a volume belong to the friend's PC, so they stay when the friend changes the name.
The settings are in `%APPDATA%\walkie-talkie\config.toml`.

## Troubleshooting

| Problem | Try |
|---|---|
| Nobody hears you in the game | Check that the microphone in the game is `CABLE Output` and that the app is running. |
| A key does nothing in the game | If the game runs as administrator, run the app as administrator too. |
| Push-to-talk types a letter into a chat or a browser | The app presses it in whichever window is active. Leave **Any other game** empty, or choose a key in the game that types nothing, such as `F9`. |
| The label is not visible over the game | It cannot cover exclusive fullscreen. Choose borderless or windowed mode. |
| **relay** next to a ping | There is no direct connection, so the voice goes through a relay server. This may add delay. |
| The voice breaks up | Open **Voice diagnostics** at the bottom of the window. It shows the delay and the losses. |
| The icon near the clock is missing | Look under the `^` arrow and drag it to the taskbar. |

## Privacy and security

- **Keep the room code between friends.** Whoever has it can talk into your microphones.
- The voice is encrypted between PCs, also when it goes through a relay.
- On a direct connection, friends can see each other's IP addresses.
- Friends know your PC by the key in `%LOCALAPPDATA%\walkie-talkie\identity.key`. It is the same in every room. Keep that file private.
- The executable is not code-signed, so Windows SmartScreen may show a warning.

## How it works

The room code is an Ed25519 key. It signs a public record with the ids of a few members, kept by the [n0](https://n0.computer) service. A newcomer reads the record and calls the members through [iroh](https://github.com/n0-computer/iroh), and everyone links to everyone. If a router prevents a direct link, the voice goes through an n0 relay.

| Path | Purpose |
|---|---|
| `src/ui` | The window, the tray icon and the label over the game |
| `src/engine.rs` | Joins the microphone, the room and push-to-talk; works without the window |
| `src/audio` | The microphone, voice buffers, the mix into the virtual cable |
| `src/net` | The room code, the public record, Opus |
| `src/net/mesh` | Links between members |
| `src/keys` | Watching the keys and pressing push-to-talk |
| `src/games.rs` | The game in front, the open programs, the usual keys of games |
| `src/driver` | Installing VB-CABLE |
| `src/config.rs` | The settings file and the identity |
| `src/startup.rs` | Starting with Windows |
| `src/update.rs` | Installing new releases |

## Build

Install [Rust](https://rustup.rs) for `x86_64-pc-windows-msvc`, the Visual Studio C++ Build Tools and CMake. Then run:

```powershell
cargo build --locked --release
```

The executable is `target/release/walkie-talkie.exe`.

## Test

```powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

GitHub runs the same checks on every pull request.

## Release

Set `version` in `Cargo.toml`, run `cargo build` to update the lockfile, and commit both. Then push a matching tag:

```powershell
git tag v1.2.3
git push origin v1.2.3
```

GitHub tests, builds and publishes the release. Every running app then updates itself from it.

## License

[PolyForm Noncommercial 1.0.0](LICENSE.md): free to use, change and share for any noncommercial purpose. Commercial use needs a separate paid license. To get one, contact [the author](https://github.com/lapkomo2018).

VB-CABLE is a separate product of VB-Audio with its own license. The app downloads it from their site.
