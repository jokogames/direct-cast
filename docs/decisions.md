# Décisions

## Rust natif avec egui
Pour la performance et un seul exécutable sans webview. Electron et Tauri ont été écartés.

## ffmpeg en sous-processus
L'encodage (NVENC ou x264) et l'envoi RTMP passent par ffmpeg via stdin, plutôt que par des bindings `libav*` : rien à lier à la compilation sous Windows, et ffmpeg gère déjà RTMP, FLV et les encodeurs matériels. Contrepartie : ffmpeg doit être installé.

## Compositeur CPU pour commencer
Une scène de texte se compose sans peine sur le CPU. Le compositeur est isolé derrière `Renderer::render` pour pouvoir passer à un rendu GPU (wgpu) quand les sources vidéo arriveront.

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
