# Explorateur

Un explorateur de fichiers rapide et gratuit pour Windows 10 et 11, écrit en Rust.

**[Le site](https://explorateur-app.github.io/)** · **[Microsoft Store](https://apps.microsoft.com/detail/9NMMW6NXS8DQ)** (sans l'option « Remplacer ») · **[Télécharger Explorateur-Setup.exe](https://github.com/skylors-prems/explorateur/releases/latest/download/Explorateur-Setup.exe)**

![L'accueil](https://explorateur-app.github.io/images/accueil.webp)

## Ce qu'il fait

- Copie, déplacement et décompression `.zip` sur plusieurs fichiers à la fois.
- Galerie de vraies images, aperçu rapide avec la barre d'espace.
- Carte de l'espace occupé, bloc par bloc (`Ctrl+E`).
- « Qui bloque ce fichier ? » : le programme qui empêche de le supprimer, et un bouton pour le fermer.
- Palette pour aller partout au clavier (`Ctrl+K`).
- Onglets, double volet, couleurs de dossiers, thèmes clair et sombre.
- En option : remplacement de l'Explorateur Windows, et raccourcis vers les projets de Claude Code.

## Vitesse mesurée

| Travail | Explorateur Windows | Explorateur |
|---|---:|---:|
| Copier 1 000 petits fichiers | 12,6 s | 0,63 s |
| Décompresser 1 000 petits fichiers | 9,5 s | 0,64 s |
| Décompresser 12 gros fichiers (480 Mo) | 4,6 s | 0,30 s |

Médiane de trois essais alternés, Core i5-11400H, SSD NVMe, Windows 11, Defender actif. En face : le moteur de l'Explorateur Windows, appelé par `Shell.Application` sans fenêtre de progression. Petits fichiers de 2 à 16 Ko. La copie d'un seul gros fichier dépend du disque et n'est pas plus rapide.

## Installer

Lance `Explorateur-Setup.exe`. Le programme n'est pas signé : Windows affiche « Windows a protégé votre ordinateur » ; choisis **Informations complémentaires**, puis **Exécuter quand même**. L'empreinte SHA-256 est donnée avec chaque version.

Tout s'installe dans `%LOCALAPPDATA%\Programs\Explorateur`, sans droits d'administrateur. Pour l'enlever : Paramètres de Windows, Applications installées.

En secours, si le programme ne démarre plus alors qu'il remplace l'Explorateur Windows : `restaurer.cmd`, dans ce même dossier, remet tout comme avant.

## Compiler

```
cargo build --release
```

Il faut Rust stable et les outils C++ de Visual Studio. Renommé avec « setup » dans son nom, le programme obtenu devient l'installeur.

- `cargo test --lib` : les tests.
- `examples/essai.rs` : pilote l'interface en mémoire, sans fenêtre, et enregistre des captures.
- `examples/copie.rs` : chronomètre les opérations sur les fichiers.

## Licence

[MIT](LICENSE). Projet indépendant, sans lien avec Microsoft ni Anthropic. Polices du site : Bricolage Grotesque et Instrument Sans (SIL Open Font License). Photos des captures : Unsplash.
