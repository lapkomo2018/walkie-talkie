# walkie-talkie

Hold a key and talk, and your voice comes out of the in-game microphone on your friends' PCs.
Works over the internet, with no server of your own and no host PC. Windows only.

## Getting started

1. Run `walkie-talkie.exe`. It installs the virtual microphone [VB-CABLE](https://vb-audio.com/Cable/) by itself. Windows will ask you to confirm.
2. Create a room and send the code to your friends. They paste it into their app.
3. In the game, choose the microphone `CABLE Output` once. In Discord, choose your real one.

Your own microphone also reaches the game through the app, so keep it running while you play.
Next time the app enters the same room by itself.

Closing the window only hides it, and the app keeps running. Its icon is near the clock: click it to open the window, right-click it and choose **Exit** to quit.
Windows may hide the icon under the `^` arrow. Drag it from there to the taskbar.
Tick **Start with Windows, near the clock** to have it always ready.

## Rooms

- Everyone is equal. A room lives while anyone is in it.
- Up to 16 people.
- **•••** next to a friend sets how loud that friend is in your game, from 0% (muted) to 200%.
- The number next to a friend's name is your ping to them. Each of you sees your own pings. **relay** means that there is no direct connection and the voice goes through a relay server, which may add delay.
- The code MUST stay between friends: whoever has it can talk into your microphones.

## Keys

- **Talk to everyone**: through everyone in the room. `F8` by default.
- **Next to a friend's name**: through that friend only.

**Push-to-talk in your games** lists the keys that the app holds while a friend talks through you. The app looks at which game is in front and takes its key.

- Some games are listed with their usual keys. If you changed the key in the game, change it here too.
- To add a game, start it and choose it in **Add a game that is running**.
- **Any other game** is the key for games that are not listed. If they use voice activation, leave it empty.

Everything you say before you release the key is played to the end: the app of your friend releases push-to-talk only after your last words.

While a friend talks, the game hears both of you, even if you are not holding push-to-talk yourself.
To let the friend be heard better, tick **Lower my voice in the game while a friend talks** and choose how much of it stays. At 0% the game hears only the friend.
If you hold push-to-talk yourself at that moment, both are heard.

## Over the game

A small label in a corner of the screen shows who is talking: green for you, yellow for the friends who talk through you.
Choose the corner, or turn it off, in **Show who is talking over the game**.
It takes no clicks and is an ordinary window, so it is not visible over a game in exclusive fullscreen. Choose borderless or windowed mode there.

## Updates

The app looks for a new [release](https://github.com/lapkomo2018/walkie-talkie/releases) at the start and every 6 hours, downloads it and offers a restart.
To stop that, untick **Install updates automatically**.

## Troubleshooting

- A key does nothing in the game: if the game runs as administrator, run the app as administrator too.
- The app presses push-to-talk in software. Some anti-cheats may ignore that or treat it as a violation. Check the rules of your game or use its voice activation.
- Push-to-talk types a letter into a chat or a browser: the app presses it in whichever window is active. Leave **Any other game** empty and list your games, or in the game choose a key that types nothing, such as `F9`.
- The settings are in `%APPDATA%\walkie-talkie\config.toml`.

## How it connects

The room code is an Ed25519 key. It signs a public record with the ids of a few members, kept by the [n0](https://n0.computer) service.
A newcomer reads the record and calls the members through [iroh](https://github.com/n0-computer/iroh), and everyone links to everyone.
The voice is compressed with Opus and encrypted. It goes directly or, if a router prevents that, through an n0 relay.
On a direct link, friends can see each other's IP addresses.

## Building

You need Rust and CMake.

```powershell
cargo build --release
```

GitHub checks every pull request with `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test`.

Automatic updates require a detached Ed25519 signature over the version and the executable.
A local build without an embedded public key skips automatic updates. Older clients do not check
signatures. Install the first trusted signed build manually.

Before the first signed release, run `cargo run --locked --example sign -- keygen "$HOME/walkie-release.key"` on a trusted machine.
Store the printed public value as the Actions variable `UPDATE_PUBLIC_KEY` and the contents of the private file
as the Actions secret `UPDATE_SIGNING_KEY`. Keep the private file outside this repository, backed up and private.
Restrict release tags to trusted maintainers. Keep the same key across versions. Changing it requires a manual install.
The signing step checks the key pair and publishes `walkie-talkie.exe.sig` beside the executable.

To publish a release, set the version in `Cargo.toml`, commit, and push a tag like `v1.2.3`. GitHub builds the program and attaches it.

## Code

| Module | What it does |
|---|---|
| `ui` | The window, the tray icon and the label over the game |
| `engine` | Joins the microphone, the room and push-to-talk; works without the window |
| `audio` | The microphone, voice buffers, the mix into the virtual cable |
| `net` | The room code, the public record, Opus |
| `net/mesh` | Links between members |
| `keys` | Watching the keys and pressing push-to-talk |
| `games` | The game in front, the open programs, the usual keys of games |
| `driver` | Installing VB-CABLE |
| `config` | The settings file |
| `startup` | Starting with Windows |
| `update` | Installing new releases |

## License

[PolyForm Noncommercial 1.0.0](LICENSE.md): free to use, change and share for any noncommercial purpose.
Commercial use needs a separate paid license. To get one, contact [the author](https://github.com/lapkomo2018).

VB-CABLE is a separate product of VB-Audio with its own license. The app downloads it from their site.
