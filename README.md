# Spinel YouTube Downloader

A small, fast Windows app for downloading YouTube videos, playlists, audio and thumbnails.
Paste a link, pick a quality, download.

![A video ready to download, with finished and running downloads below it](docs/screenshots/downloads.png)

- **Best quality by default.** You get YouTube's own video and audio streams, joined without re-encoding, up to 8K.
- **Playlists.** Choose which videos you want; they are saved in order, in a folder named after the playlist.
- **Editor-friendly files.** One switch gives you files that Adobe Premiere and other video editors import without trouble.
- **Audio only and thumbnails.** Save just the sound, or just the picture.
- **Small.** The installer is about 1.6 MB and the app opens in well under a second.

## Install

1. Open the [latest release](../../releases/latest) and download the file ending in `-setup.exe`.
2. Run it. The app installs for your Windows account only, so it does not ask for administrator rights.
3. Start **Spinel YouTube Downloader** from the Start menu.

Windows 10 or 11 is required.

Two things to expect the first time:

- **Windows may warn you about the installer.** It is not code-signed, so SmartScreen can show "Windows protected your PC". Choose **More info**, then **Run anyway**.
- **The first start takes a minute.** The app fetches the tools it works with ([yt-dlp](https://github.com/yt-dlp/yt-dlp), [ffmpeg](https://ffmpeg.org/) and [Deno](https://deno.com/), about 100 MB) into its own folder. Nothing is installed system-wide, and yt-dlp is kept up to date automatically from then on.

## Download a video

Copy a YouTube link and paste it into the box at the top. Ordinary videos, Shorts and `youtu.be` links all work. If the link is already on your clipboard, the app offers it with one click.

![A pasted link showing the video's title, channel, quality list and options](docs/screenshots/video.png)

The app shows the video and selects the highest quality. Choose another one from the list if you like, then press **Download**. The line next to the list tells you what you will get: the format and the file size.

Downloads appear in the list underneath, and you can keep pasting links while they run. When one is finished, the buttons beside it play the file or show it in its folder. Files go to your Downloads folder unless you choose another one in [settings](#settings).

## Download a playlist

Paste a playlist link and the app lists every video in it. All of them are selected to begin with; untick the ones you do not want and press **Download**. The quality starts at **Best**; you can pick a lower one for the whole list.

![A playlist with its videos listed and selected](docs/screenshots/playlist.png)

The videos are saved in a folder named after the playlist and numbered in playlist order. A video that does not exist in the quality you picked is saved in the closest quality it has.

If you paste a link to a single video that belongs to a playlist, you get the video, with a **Download the whole playlist** link under its title.

## Files for video editing

YouTube's best-quality streams use newer formats (AV1, VP9, Opus) that many video editors refuse to open. Turn on **Editor-friendly** before downloading and the app makes a file that Adobe Premiere and other editors import directly.

![The Editor-friendly switch with its explanation open](docs/screenshots/editor-friendly.png)

- **1080p and below:** the app takes YouTube's own editor-ready version (H.264 video with AAC audio). There is no waiting and nothing is converted.
- **Above 1080p:** YouTube has no such version, so the app downloads the best one and converts it on your computer. This takes a while and the file is larger; the picture stays visually the same.

Leave it off when you only want to watch: you get the best quality in a smaller file. The **?** next to the switch shows this explanation in the app.

## Audio only and thumbnails

- **Audio only** saves just the sound. By default this is YouTube's original audio, untouched, which is the best quality there is. MP3 and WAV can be chosen in settings.
- **Save thumbnail** saves the video's picture as a JPG without downloading the video. In a playlist, **Save thumbnails** does the same for every selected video.

## Settings

The button at the top right opens the settings.

![The settings panel](docs/screenshots/settings.png)

| Setting | What it does |
| --- | --- |
| Download folder | Where files are saved. |
| Quality selected at first | Start each new link at the highest quality, or at the one you used last time. |
| Audio-only format | Original (best quality), MP3 or WAV. |
| Editor-friendly video | H.264, which suits almost everything, or ProRes, which makes very large files. |
| Allow HDR video | Off by default, because HDR looks washed out on screens that are not HDR. |
| YouTube account | Sign in or out (see below). |
| Download engine | Shows the versions of the tools and checks for updates. |

## Signing in to YouTube

You do not need an account for most videos. YouTube asks for one in a few cases, such as age-restricted or members-only videos, or when it wants to confirm you are not a bot. The app then shows a **Sign in to YouTube** button, and the video loads by itself once you are signed in. You can also sign in beforehand, in settings.

Signing in happens on Google's own page, in a separate window; the app never sees your password. It keeps only the resulting session, encrypted, on your computer.

![Settings while signed in, showing the account and a Sign out button](docs/screenshots/signed-in.png)

While you are signed in, your name and picture are shown at the top of the window and in settings. **Sign out** in settings deletes the saved session.

Downloading a lot while signed in can get an account flagged by YouTube. If you download often, a second account is the safer choice.

## Uninstall

Remove the app from **Windows Settings → Apps → Installed apps**. The uninstaller offers to delete the app's data as well: the downloaded tools, your settings and the saved sign-in, all kept in `%LOCALAPPDATA%\app.ytdownloader.desktop`. Your downloaded files are never touched.

## Build from source

You need Windows 10 or 11, [Rust](https://rustup.rs/), [Node.js](https://nodejs.org/) and [pnpm](https://pnpm.io/).

```powershell
pnpm install
powershell -ExecutionPolicy Bypass -File scripts\build.ps1
```

The app is written to `src-tauri\target\release\youtube-downloader.exe` and the installer to `src-tauri\target\release\bundle\nsis\`. Add `-NoBundle` to skip the installer.

The app is built with [Tauri 2](https://tauri.app/) (Rust) and [Solid](https://www.solidjs.com/) (TypeScript).

## A note on use

Download only videos you have the right to download, such as your own uploads or content whose licence allows it, and follow YouTube's terms of service.
