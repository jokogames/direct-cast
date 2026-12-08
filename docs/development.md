# Développement

Prérequis : Rust stable (MSVC), Windows, ffmpeg dans le PATH (`winget install Gyan.FFmpeg`) ou `ffmpeg.exe` à côté de l'exécutable.

```powershell
cargo run --release
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

Les tests du compositeur lisent les polices système de Windows (Segoe UI ou Arial), ou DejaVu sous Linux, où les tests passent aussi. Ceux qui lancent ffmpeg (mire, encodage d'une scène dans un fichier) ne font rien s'il n'est pas installé.

CI et publication : voir [deploy.md](deploy.md).

Règles du dépôt : code, commentaires et commits en anglais ; textes de l'interface en français ; pas de `unwrap()`/`expect()` hors tests ; pas d'`unsafe`.
