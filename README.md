# Direct Cast

Logiciel de streaming pour Windows, en Rust (egui) : compose une scène et la diffuse sur Twitch via ffmpeg.

## État

Première itération :
- connexion au compte Twitch ;
- une scène « Test » avec une source texte modifiable, et son aperçu ;
- diffusion en 1280×720 à 30 i/s (NVENC ou x264).

## Lancer

1. Créer une application sur la console développeur Twitch (voir [docs/twitch.md](docs/twitch.md)).
2. Installer ffmpeg : `winget install Gyan.FFmpeg`.
3. `cargo run --release`, coller le Client ID, se connecter, puis « Démarrer le stream ».

Documentation : [docs/](docs/README.md).
