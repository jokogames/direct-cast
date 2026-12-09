# CI et déploiement

Tout part d'un tag `v*` poussé sur GitHub ; rien ne tourne sur les push de branche. Le tag doit correspondre à la version de `Cargo.toml` (`v0.1.0` pour `version = "0.1.0"`), sinon la CI s'arrête.

## Workflow `.github/workflows/ci.yml`

| Job | Machine | Étapes |
|---|---|---|
| **Build** | Windows | vérification du tag, `cargo fmt --check`, clippy sans warning, tests, build release, envoi de l'exécutable en artefact |
| **Deploy** | Ubuntu | récupère l'exécutable, prépare la clé SSH, publie la release GitHub du tag avec l'exécutable (marquée « latest »), puis lance `deploy/deploy.sh` ; le bouton de la page pointe vers `releases/latest/download/direct-cast.exe` |

Secrets du dépôt : `DEPLOY_HOST`, `DEPLOY_USER`, `DEPLOY_SSH_KEY` (clé privée dédiée à ce dépôt).
Variable facultative : `TWITCH_CLIENT_ID`, compilée dans l'exécutable pour que l'utilisateur n'ait pas à saisir de Client ID.

```powershell
gh variable set TWITCH_CLIENT_ID --body "<client id>"
```

## Serveur

`deploy/setup.sh`, lancé une fois en root avec la clé publique de déploiement, crée :

- l'utilisateur système `direct-cast`, sous lequel se connecte le déploiement (jamais root) ;
- le dossier `/var/www/html/direct-cast`, qui lui appartient ;
- l'autorisation de la clé, avec l'option `restrict`.

Le serveur web sert déjà `/var/www/html` à la racine du site : aucune configuration n'est modifiée. Le script est idempotent.

## Publication

`deploy/deploy.sh` génère la page à partir de `deploy/site/index.html` (version, taille, date, SHA-256), envoie la page et l'exécutable dans un dossier temporaire, les met en place par renommage (exécutable d'abord), puis vérifie la page et le téléchargement en HTTPS.

Le résultat se trouve à `https://<hôte>/direct-cast/`. Pour seulement générer la page en local :

```powershell
bash deploy/deploy.sh --exe target/release/direct-cast.exe --version 0.1.0 --stage-only
```

## Publier une version

1. Monter `version` dans `Cargo.toml`, commiter, pousser.
2. `git tag v<version>` puis `git push origin v<version>`.
