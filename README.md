# Direct Cast

Logiciel de streaming pour Windows, en Rust (egui) : compose une scène et la diffuse sur Twitch via ffmpeg.

## État

En cours, après la 0.3 :
- connexion au compte Twitch ;
- plusieurs scènes (ajouter, dupliquer, renommer, supprimer), gardées d'une session à l'autre ;
- propriétés : opacité, rotation, miroir, recadrage, bordure, contour et ombre du texte, fond en dégradé ou en image ;
- sources : texte, image, capture d'écran (entier ou une zone), capture de fenêtre, webcam,
  mire de test, et entrées audio mixées dans le stream ;
- aperçu où l'on clique une source pour la choisir et la fait glisser pour la déplacer ;
- diffusion de 854×480 à 1920×1080, à 30 ou 60 i/s, de 1000 à 8000 kb/s (NVENC ou x264).

## Lancer

1. Créer une application sur la console développeur Twitch (voir [docs/twitch.md](docs/twitch.md)).
2. Installer ffmpeg : `winget install Gyan.FFmpeg`.
3. `./run.ps1` (en release ; `-Debug`, `-Test` et les autres options : `./run.ps1 -Help`), se connecter, puis « Démarrer le stream ».

Documentation : [docs/](docs/README.md).
