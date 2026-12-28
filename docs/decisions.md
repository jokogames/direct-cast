# Décisions

## Rust natif avec egui
Pour la performance et un seul exécutable sans webview. Electron et Tauri ont été écartés.

## ffmpeg en sous-processus
L'encodage (NVENC ou x264) et l'envoi RTMP passent par ffmpeg via stdin, plutôt que par des bindings `libav*` : rien à lier à la compilation sous Windows, et ffmpeg gère déjà RTMP, FLV et les encodeurs matériels. Contrepartie : ffmpeg doit être installé.

## Compositeur CPU, pour l'instant
Une scène de texte se compose sans peine sur le CPU, et avec les sources vidéo aussi : le compositeur copie au plus proche voisin, ligne par ligne, et une scène plein écran en 1080p tient ses 30 i/s. Il reste isolé derrière `Renderer::render` pour passer à un rendu GPU (wgpu) le jour où des filtres, des transitions ou beaucoup de sources l'exigeront.

## Captures par Windows, sans ffmpeg
ffmpeg est en train d'être retiré : il fallait l'installer à part. Les captures sont les premières parties.
- **Écran** : duplication du bureau (DXGI). Contrairement à Windows Graphics Capture, elle ne dessine pas de bord jaune autour de l'écran sous Windows 10. Elle livre l'image sans le curseur, ajouté ensuite.
- **Fenêtre** : Windows Graphics Capture, juste même quand une autre fenêtre passe devant. Sous Windows 10, le système entoure la fenêtre filmée d'un bord jaune, absent de l'image.
- **Webcam** : Media Foundation, qui décode aussi ce que la caméra envoie. Pas de crate de plus, l'encodage s'en servira aussi.

L'`unsafe` que cela demande reste dans `src/native`, derrière des fonctions sûres.

## Audio mixé par ffmpeg
Chaque entrée audio visible de la scène active est ouverte par le ffmpeg du flux (dshow), mise à son volume, recalée sur l'horloge (`aresample=async=1`) et mixée (`amix`). Le son du bureau passe par une entrée « Mixage stéréo » quand le pilote l'offre. Les entrées sont fixées au démarrage du flux : changer de scène change l'image, pas le son.

## Device Code Flow pour Twitch
Pas de secret client dans un exécutable distribué, pas de serveur HTTP local. L'application Twitch doit être de type « Public ».

## Jetons dans le Gestionnaire d'identification Windows
Plutôt qu'un fichier en clair dans le dossier de configuration.

## Piste audio silencieuse
Twitch attend une piste audio. Une source `anullsrc` en tient lieu tant qu'il n'y a pas de sources audio.

## Déploiement sous un utilisateur dédié
La CI se connecte au serveur avec une clé propre à ce dépôt, sous l'utilisateur `direct-cast`, qui ne peut écrire que dans le dossier du site. Une fuite de la clé ne donne donc pas la main sur la machine.

## Client ID compilé dans l'exécutable publié
Un Client ID Twitch n'est pas un secret. Le compiler via la variable `TWITCH_CLIENT_ID` évite à l'utilisateur de créer sa propre application Twitch ; il peut toujours en saisir un autre.

## Repli automatique sur x264
Les builds récents de ffmpeg exigent un pilote NVIDIA récent pour NVENC, que des GPU plus anciens ne reçoivent plus. Au démarrage du flux, un court encodage de test vérifie que NVENC s'ouvre vraiment ; sinon la diffusion part en x264 et l'interface le signale.
