# Spinel YouTube Downloader

A small, fast Windows desktop app for downloading YouTube videos, audio, thumbnails and playlists.

- Paste a link, pick a quality, download.
- **Editor-friendly** mode makes files that Adobe Premiere and other video editors import directly (H.264/AAC, or ProRes).
- **Audio only**: the original audio, MP3 or WAV.
- **Playlists**: choose which videos to download; they go into a folder named after the playlist.
- **Thumbnails**: save a video's thumbnail, or those of a playlist's selected videos, as JPG.
- Optional YouTube sign-in for videos that need it. The session is stored encrypted on your computer.

The installer is about 1.6 MB. On first launch the app downloads the tools it relies on
([yt-dlp](https://github.com/yt-dlp/yt-dlp), [ffmpeg](https://ffmpeg.org/) and [Deno](https://deno.com/))
into its own data folder and keeps yt-dlp up to date by itself. Nothing is installed system-wide.

## Building

Requirements: Windows 10 or 11, [Rust](https://rustup.rs/), [Node.js](https://nodejs.org/) and [pnpm](https://pnpm.io/).

```powershell
pnpm install
powershell -ExecutionPolicy Bypass -File scripts\build.ps1
```

The app is written to `src-tauri\target\release\youtube-downloader.exe` and the installer to
`src-tauri\target\release\bundle\nsis\`. Add `-NoBundle` to skip the installer.

## Built with

[Tauri 2](https://tauri.app/) (Rust) and [Solid](https://www.solidjs.com/) (TypeScript).
