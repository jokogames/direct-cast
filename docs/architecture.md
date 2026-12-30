# Architecture

| Module | Rôle |
|---|---|
| `main.rs` | Ouvre la fenêtre eframe. |
| `app.rs` | État de l'application et ce que lancent les boutons. |
| `app/views.rs` | Ce qui est à l'écran : compte en haut, scènes et sources à gauche, source choisie et réglages à droite, aperçu au centre, gros bouton et état du direct en bas. |
| `theme.rs` | Thème ardoise, couleur d'accent au choix, listes, police d'icônes (Phosphor), éléments communs. |
| `app/properties.rs` | Le panneau de droite : réglages de la source choisie, de la scène, de la diffusion et de l'interface. |
| `scene.rs` | Modèle : `SceneCollection` > `Scene` > `Source`, avec l'apparence de chaque source (`Look`, `TextStyle`). |
| `scene/draw.rs` | Compositeur CPU (`Renderer`), qui produit une image RGBA à la taille du canevas (`Canvas`). |
| `media.rs` | Pixels des sources raster : images décodées une fois et gardées, captures filmées chacune sur son thread, mire de test. |
| `native/` | Ce que Windows donne directement : écrans (duplication du bureau, plus le curseur), fenêtres (Windows Graphics Capture), webcams (Media Foundation). Le seul endroit avec de l'`unsafe`. |
| `stream.rs` | Lance ffmpeg, lui envoie les images à 30 ou 60 i/s sur stdin, lui sert le son mixé par une connexion locale, lit son journal. |
| `audio.rs` | Entrées audio écoutées, niveaux, mixage à 48 kHz stéréo. La capture elle-même est dans `native/sound.rs` (WASAPI). |
| `audio/filters.rs`, `app/sound.rs` | Ce qui est fait à chaque entrée avant le mixage, et l'onglet Micro, son qui le règle. |
| `stream/direct.rs` | Diffusion et enregistrement sans ffmpeg : cadence, encodeurs de Windows (`native/encode.rs`), mise en ordre et envoi. |
| `h264.rs`, `rtmp.rs` | Mise en forme H.264 et AAC pour RTMP, et le protocole lui-même. |
| `app/stage.rs`, `app/shape.rs`, `app/history.rs` | L'aperçu à la souris et au clavier, sa géométrie (aimantation, poignées), annuler et rétablir. |
| `app/infos.rs`, `twitch/channel.rs` | Infos du stream : bandeau, fenêtre, préréglages, appels à Twitch. |
| `app/chat.rs`, `twitch/chat.rs` | Chat : l'onglet, l'écoute (EventSub en WebSocket) et l'envoi. |
| `mp4.rs` | Fichiers des enregistrements. |
| `hotkeys.rs`, `native/hotkeys.rs` | Raccourcis globaux : les touches et leurs actions, puis leur écoute par Windows. |
| `twitch.rs` | Connexion OAuth (device code), validation et renouvellement du jeton, clé de stream. |
| `config.rs` | Réglages persistants (`config.toml`) et scènes (`scenes.json`, écrit une seconde après la dernière modification et à la fermeture) dans le dossier de configuration de l'utilisateur. |
| `sync.rs` | Verrous qui survivent à l'empoisonnement. |

## Threads

- **UI** : egui. Ne fait jamais d'appel réseau ; reçoit les résultats des tâches de fond par un canal `mpsc` et redemande un rendu.
- **Tâches de fond** : un thread par appel Twitch (connexion, restauration de session, récupération de la clé).
- **Captures** : un thread par chose filmée, qui garde la dernière image et recommence seul après un problème.
- **Flux** : un thread compose et écrit les images dans stdin de ffmpeg, cadencé sur l'heure de départ ; un second lit stderr de ffmpeg pour le journal ; un troisième mixe le son sur la même horloge.
- **Son** : un thread par entrée utilisée par une scène, arrêté quand plus aucune ne s'en sert. Il applique aussi les filtres. Un de plus joue les micros écoutés, s'il y en a.
- **Enregistrement** : les mêmes threads que le flux, en double, avec leur propre encodeur : l'un peut s'arrêter ou échouer sans toucher à l'autre. Chacun écoute le mixage à son rythme (`audio::Listener`).
- **Chat** : un thread qui écoute, et se reconnecte seul.
- **Raccourcis globaux** : un thread, qui dort tant qu'aucun n'est réglé.

## Données

La `SceneCollection` est partagée (`Arc<RwLock<…>>`) entre l'UI, qui l'édite, et le thread de flux, qui la lit. Chaque modification incrémente `revision` : l'aperçu et le flux ne recomposent l'image que si la révision a changé, ou si la scène active contient une capture visible (elle change d'elle-même). Pendant la diffusion, l'aperçu affiche l'image envoyée au lieu de la recomposer.

Les captures sont partagées par ce qu'elles filment (deux sources sur la même webcam n'ouvrent qu'une capture) et tournent pour toutes les scènes, pour qu'un changement de scène soit immédiat. Leurs images gardent leurs proportions et sont réduites si elles dépassent le canevas. Le compositeur la place ensuite dans la boîte de sa source en gardant ses proportions.

## Pipeline vidéo

```
captures natives (écran, fenêtre) ─┐
images ───────────────────────────┤
SceneCollection ─► Renderer (CPU, RGBA) ─► stdin ffmpeg ─► h264_nvenc | libx264 ─┐
WASAPI (son du PC, micros) ─► Audio::mix ─► TCP local ─► ffmpeg ─► AAC ───────┴─► FLV/RTMP ─► Twitch
```
