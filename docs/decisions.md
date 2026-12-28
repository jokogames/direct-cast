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

## Son capté et mixé par l'app
Les entrées sont lues par WASAPI (crate `wasapi`), que Windows convertit lui-même en 48 kHz stéréo. Le son du PC est ce que joue la sortie par défaut : pas besoin d'une entrée « Mixage stéréo ». Le mixage demande à chaque entrée autant d'échantillons que l'horloge du flux en réclame ; une entrée en retard compte comme du silence, une entrée en avance perd ce qui dépasse 0,2 s. Il suit la scène active : changer de scène ou couper une source s'entend tout de suite. Au-delà de 0,8 le mixage est adouci pour ne pas saturer. Les entrées restent ouvertes tant qu'une scène s'en sert, pour que les vumètres bougent avant le direct. En attendant l'encodage natif, ffmpeg reçoit ce mixage par une connexion locale, son entrée standard étant prise par l'image.

## Device Code Flow pour Twitch
Pas de secret client dans un exécutable distribué, pas de serveur HTTP local. L'application Twitch doit être de type « Public ».

## Jetons dans le Gestionnaire d'identification Windows
Plutôt qu'un fichier en clair dans le dossier de configuration.

## Réglages du son par entrée, pas par scène
Un micro se règle une fois : ses filtres sont rangés par entrée (`SceneCollection::desk`), le volume et la coupure restent à la source, donc à la scène. Les filtres tournent dans le thread de l'entrée, une seule fois quel que soit le nombre de ceux qui écoutent. La réduction de bruit est RNNoise, dans sa version Rust (`nnnoiseless`), qui ajoute 10 ms.

Le son d'un seul programme passe par la capture par processus de Windows, retrouvé par le nom de son fichier pour marcher encore après un redémarrage.

Les pistes séparées ne sont ni baissées quand on parle ni touchées par le volume général : elles servent au montage. La première piste est celle que les lecteurs jouent.

## Piste audio silencieuse
Twitch attend une piste audio. Sans source audio, le mixage donne du silence.

## Déploiement sous un utilisateur dédié
La CI se connecte au serveur avec une clé propre à ce dépôt, sous l'utilisateur `direct-cast`, qui ne peut écrire que dans le dossier du site. Une fuite de la clé ne donne donc pas la main sur la machine.

## Client ID compilé dans l'exécutable publié
Un Client ID Twitch n'est pas un secret. Le compiler via la variable `TWITCH_CLIENT_ID` évite à l'utilisateur de créer sa propre application Twitch ; il peut toujours en saisir un autre.

## Repli automatique sur x264
Les builds récents de ffmpeg exigent un pilote NVIDIA récent pour NVENC, que des GPU plus anciens ne reçoivent plus. Au démarrage du flux, un court encodage de test vérifie que NVENC s'ouvre vraiment ; sinon la diffusion part en x264 et l'interface le signale.

## Diffusion par Windows et par nous-mêmes
Les encodeurs H.264 (celui de la carte graphique s'il marche, sinon celui de Microsoft) et AAC de Media Foundation remplacent ffmpeg, et `rtmp.rs` parle à Twitch : plus rien à installer. Une image d'essai est encodée avant de choisir la carte graphique, certains pilotes acceptant tout pour échouer ensuite. Si le PC est trop lent, des images sont sautées plutôt que de prendre du retard. NVENC, AMF et Quick Sync sont les encodeurs que les pilotes déclarent à Windows : ils sont listés et choisis par leur nom, sans rien embarquer ; si celui choisi ne marche pas, le meilleur qui marche le remplace, et l'interface montre lequel tourne. Le journal du dernier flux est gardé dans `last-stream.log`, clé masquée. ffmpeg reste au choix dans les réglages tant qu'un vrai direct n'a pas validé ce chemin.

## Gestes de l'aperçu
Ceux d'OBS quand ils existent (Ctrl suspend l'aimantation, Alt recadre en tirant un bord, Maj libère les proportions), ceux des logiciels de dessin sinon (Alt en déplaçant copie, Maj garde l'axe, tourne par pas). Chaque geste repart de la source telle qu'elle était au début : rien ne s'accumule. Annuler garde des copies entières des scènes, petites, une par modification terminée.

## Enregistrements en MP4 écrits par nous
Pendant l'enregistrement le fichier est fragmenté (un morceau à chaque image entière, toutes les deux secondes) : après un plantage, seul le dernier est perdu. À la fin, une table complète est ajoutée et l'en-tête du début cache les fragments : le fichier devient un MP4 ordinaire, que lecteurs et logiciels de montage parcourent sans peine. L'enregistrement a son propre encodeur, car un disque accepte bien plus de débit que Twitch.

## Raccourcis globaux vides au départ
Une touche prise par `RegisterHotKey` ne marche plus ailleurs : rien n'est pris sans que la personne l'ait choisi. Une lettre seule est refusée, F12 aussi (Windows la réserve). Le raccourci du stream démarre sans montrer les infos : pendant un jeu, personne ne les verrait.

## Transitions dans le modèle
La scène quittée et l'heure du changement sont dans `SceneCollection` : l'aperçu, le flux et l'enregistrement calculent la même transition, chacun à sa cadence. Le son passe d'une scène à l'autre de la même façon.
