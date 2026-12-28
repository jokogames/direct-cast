# Développement

Prérequis : Rust stable (MSVC), Windows, ffmpeg dans le PATH (`winget install Gyan.FFmpeg`) ou `ffmpeg.exe` à côté de l'exécutable.

```powershell
./run.ps1          # l'application, en release
./run.ps1 -Debug   # en debug
./run.ps1 -Test    # les tests
./run.ps1 -Check   # format et clippy, comme la CI
```

`./run.ps1 -Help` liste les options ; `./run.sh` fait la même chose sous Linux et macOS.

Les tests du compositeur lisent les polices système de Windows (Segoe UI ou Arial), ou DejaVu sous Linux, où les tests passent aussi. Ceux qui lancent ffmpeg (mire, encodage d'une scène dans un fichier) ne font rien s'il n'est pas installé.

CI et publication : voir [deploy.md](deploy.md).

Règles du dépôt : code, commentaires et commits en anglais ; textes de l'interface en français ; pas de `unwrap()`/`expect()` hors tests ; pas d'`unsafe` hors de `src/native`.

## Voir l'interface sans l'ouvrir
Le test `the_window_is_laid_out` dessine toute la fenêtre sans écran. Avec la variable `DIRECT_CAST_SHOTS` (un dossier existant), il y écrit des images PNG de l'interface ; il faut alors une carte graphique.

## Essayer les vraies captures
`cargo test the_real_screen -- --ignored --nocapture` filme l'écran principal trois secondes et compte les images ; avec `DIRECT_CAST_WINDOW` (un titre), aussi cette fenêtre. Un écran immobile donne peu d'images : c'est normal.
