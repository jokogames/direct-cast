# Direct Cast

Logiciel de streaming pour Windows, en Rust (egui) : compose une scène et la diffuse sur Twitch.

## État

En cours, après la 0.3 :
- connexion au compte Twitch ;
- plusieurs scènes (ajouter, dupliquer, renommer, supprimer), gardées d'une session à l'autre ;
- propriétés : opacité, rotation, miroir, recadrage, bordure, coins arrondis, contour et ombre du texte, fond en dégradé ou en image ;
- sources : texte, image, capture d'écran (entier ou une zone), capture de fenêtre, webcam,
  mire de test, son du PC et micros mixés dans le stream, avec vumètre, volume et bouton pour couper ;
- aperçu à la souris et au clavier : aimantation, redimensionnement, rotation, recadrage, copier et coller, annuler et rétablir (F1 montre tous les raccourcis) ;
- infos du stream modifiables dans l'app, en direct aussi : titre, catégorie, tags, langue, préréglages liés aux scènes ;
- chat Twitch dans l'app : lire, écrire, messages modérés retirés ;
- onglet Micro, son : réduction de bruit, porte, égaliseur, compresseur, limiteur, décalage, écoute au casque, son d'un seul programme, PC qui baisse quand on parle ;
- enregistrement en MP4 dans Vidéos/Direct Cast, en stream ou non, avec son propre débit et, au choix, une piste pour les micros et une pour le PC ;
- transitions entre les scènes (coupe, fondu, glissement), pour l'image et le son ;
- raccourcis globaux, qui marchent pendant un jeu : stream, enregistrement, micros, scènes ;
- diffusion de 854×480 à 1920×1080, à 30 ou 60 i/s, de 1000 à 8000 kb/s, avec l'encodeur de la carte graphique (NVENC, AMF, Quick Sync) ou du processeur, choisi par son nom (ou ffmpeg).

## Lancer

`./run.ps1` (en release ; `-Debug`, `-Test` et les autres options : `./run.ps1 -Help`), se connecter, puis « Démarrer le stream ». Rien d'autre à installer. Pour passer par ffmpeg (Réglages, Encodeur) : `winget install Gyan.FFmpeg`.

Documentation : [docs/](docs/README.md).
