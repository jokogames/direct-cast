# Architecture

| Module | Rôle |
|---|---|
| `main.rs` | Ouvre la fenêtre eframe. |
| `app.rs` | Interface : barre du haut (compte), scènes et sources à gauche, diffusion à droite, aperçu au centre, journal ffmpeg en bas. |
| `scene.rs` | Modèle (`SceneCollection` > `Scene` > `Source`) et compositeur CPU (`Renderer`) qui produit une image RGBA 1280×720. |
| `stream.rs` | Lance ffmpeg, lui envoie les images à 30 i/s sur stdin, lit son journal. |
| `twitch.rs` | Connexion OAuth (device code), validation et renouvellement du jeton, clé de stream. |
| `config.rs` | Réglages persistants (TOML dans le dossier de configuration de l'utilisateur). |
| `sync.rs` | Verrous qui survivent à l'empoisonnement. |

## Threads

- **UI** : egui. Ne fait jamais d'appel réseau ; reçoit les résultats des tâches de fond par un canal `mpsc` et redemande un rendu.
- **Tâches de fond** : un thread par appel Twitch (connexion, restauration de session, récupération de la clé).
- **Flux** : un thread compose et écrit les images dans stdin de ffmpeg, cadencé sur l'heure de départ ; un second lit stderr de ffmpeg pour le journal.

## Données

La `SceneCollection` est partagée (`Arc<RwLock<…>>`) entre l'UI, qui l'édite, et le thread de flux, qui la lit. Chaque modification incrémente `revision` : l'aperçu et le flux ne recomposent l'image que si la révision a changé.

## Pipeline vidéo

```
SceneCollection ─► Renderer (CPU, RGBA) ─► stdin ffmpeg ─► h264_nvenc | libx264 + AAC (silence) ─► FLV/RTMP ─► Twitch
```
