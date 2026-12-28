# Twitch

## Application côté Twitch

Sur https://dev.twitch.tv/console/apps (la double authentification du compte est obligatoire) :

- **OAuth Redirect URLs** : `http://localhost` (exigé par le formulaire, inutilisé par le device flow) ;
- **Category** : Broadcaster Suite ;
- **Client Type** : **Public**, indispensable pour le device flow sans secret.

Seul le Client ID est nécessaire. Celui de l'application Joko Games (`nioc7337sgm3azlx5xsvmmiz818ani`, client Public, catégorie Broadcaster Suite) est intégré par défaut : aucune saisie au lancement. On peut le remplacer dans « Avancé : utiliser une autre application Twitch », ou via la variable d'environnement `DIRECT_CAST_TWITCH_CLIENT_ID` (à l'exécution ou à la compilation).

## Connexion

Device Code Grant Flow :

1. `POST id.twitch.tv/oauth2/device` avec le Client ID et les scopes : `channel:read:stream_key` (clé de stream), `channel:manage:broadcast` (infos du stream), `user:read:chat` et `user:write:chat` (chat). Ils sont demandés d'un coup pour ne se connecter qu'une fois ; une session plus ancienne, qui n'a que la clé, permet toujours de diffuser et l'app propose de se reconnecter pour le reste.
2. La page de validation s'ouvre dans le navigateur ; l'app affiche le code à vérifier.
3. L'app interroge `POST id.twitch.tv/oauth2/token` à l'intervalle indiqué (`authorization_pending`, `slow_down`).

Les jetons sont rangés dans le Gestionnaire d'identification Windows. Au démarrage ils sont validés (`/oauth2/validate`) et renouvelés si besoin. Les refresh tokens d'un client public sont à usage unique : le nouveau jeton est enregistré immédiatement.

## Infos du stream

Un bandeau au-dessus de l'aperçu montre le titre, la catégorie et les tags en place ; « Modifier » ouvre une fenêtre pour les changer, en direct aussi (`GET` et `PATCH helix/channels`, `helix/search/categories`). Seul ce qui a changé est envoyé.

- Limites de Twitch : titre de 140 caractères, 10 tags de 25 lettres ou chiffres, 6 étiquettes de contenu sensible.
- Préréglages et dernières catégories sont dans `stream-infos.json`, à côté des réglages. Une scène peut être liée à un préréglage : il est mis en place quand elle passe à l'antenne pendant un direct, ou au démarrage.
- **Impossible par l'API** : le texte de la notification envoyée aux abonnés. Il se change dans le tableau de bord de Twitch.

## Chat

L'onglet « Chat » du panneau de droite. L'app écoute par EventSub en WebSocket (`wss://eventsub.wss.twitch.tv/ws`, `src/twitch/chat.rs`) : messages, messages supprimés, utilisateurs exclus, chat vidé. Elle se reconnecte seule, de plus en plus espacé (jusqu'à une minute), et suit les changements de serveur que Twitch demande, vers ses adresses seulement. L'envoi passe par `POST helix/chat/messages` (500 caractères). Les émotes sont montrées par leur nom.

## Diffusion

La clé est récupérée à chaque démarrage via `GET helix/streams/key`, puis envoyée à `rtmp://live.twitch.tv/app/<clé>` (serveur d'ingestion choisi automatiquement par Twitch). La clé n'apparaît jamais dans l'interface : elle est masquée dans le journal ffmpeg.

Réglages : résolution de 854×480 à 1920×1080 (1280×720 par défaut), 30 ou 60 i/s, GOP 2 s, CBR (3000 kb/s par défaut, jusqu'à 8000), AAC 160 kb/s (128 par ffmpeg), silencieux sans entrée audio.
