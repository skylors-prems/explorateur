#!/bin/bash
# Fabrique dist/Explorateur-Magasin.msix, à déposer dans l'Espace partenaires de Microsoft.
# Usage : magasin/paquet.sh "<nom>" "<éditeur CN=…>" "<nom d'éditeur affiché>" ["<titre réservé>"]
# Ces valeurs sont dans Gestion des produits, Identité du produit. Microsoft signe lui-même.
set -euo pipefail
cd "$(dirname "$0")/.."
NOM=${1:?nom du paquet}; EDITEUR=${2:?éditeur CN=…}; AFFICHE=${3:?nom affiché}; TITRE=${4:-Explorateur}
EXE=${EXE:-target/release/explorateur.exe}
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
OUTILS=$(ls -d "/c/Program Files (x86)/Windows Kits/10/bin/"*/x64 | tail -1)
# Essais : autre programme, autre dossier, autre commande.
ALIAS=${ALIAS:-explorateur.exe}
DIR=${DIR:-target/magasin}
SORTIE="$PWD/${SORTIE:-dist/Explorateur-Magasin.msix}"
rm -rf "$DIR" && mkdir -p "$DIR/images" dist
cp "$EXE" "$DIR/explorateur.exe"
python - "$NOM" "$EDITEUR" "$AFFICHE" "$TITRE" "$VERSION" "$ALIAS" "$DIR" <<'P'
import sys
from xml.sax.saxutils import escape
from pathlib import Path
sys.path.insert(0, 'assets')
from PIL import Image
from logo import draw
t = Path('magasin/AppxManifest.xml').read_text('utf8')
for k, v in zip(['NOM', 'EDITEUR', 'AFFICHE', 'TITRE', 'VERSION', 'ALIAS'], sys.argv[1:7]):
    t = t.replace(f'@{k}@', escape(v, {'"': '&quot;'}))
out = Path(sys.argv[7])
(out / 'AppxManifest.xml').write_text(t, 'utf8')
# L'éditeur du Registre lit les accents seulement en UTF-16.
for f in Path('magasin').glob('*.reg'):
    (out / f.name).write_bytes(f.read_text('utf8').replace('\n', '\r\n').encode('utf-16'))
def put(name, w, h, logo):
    im = Image.new('RGBA', (w, h))
    im.alpha_composite(draw(logo), ((w - logo) // 2, (h - logo) // 2))
    im.save(out / 'images' / name)
for s in (100, 125, 150, 200, 400):
    k = s / 100
    put(f'Magasin.scale-{s}.png', round(50 * k), round(50 * k), round(46 * k))
    put(f'Carre44.scale-{s}.png', round(44 * k), round(44 * k), round(40 * k))
    put(f'Carre71.scale-{s}.png', round(71 * k), round(71 * k), round(44 * k))
    put(f'Carre150.scale-{s}.png', round(150 * k), round(150 * k), round(84 * k))
    put(f'Carre310.scale-{s}.png', round(310 * k), round(310 * k), round(150 * k))
    put(f'Large310.scale-{s}.png', round(310 * k), round(150 * k), round(84 * k))
# Barre des tâches et menu Démarrer : l'icône seule, à la taille exacte.
for s in (16, 20, 24, 30, 32, 36, 40, 48, 60, 64, 72, 80, 96, 256):
    for kind in ('', '_altform-unplated', '_altform-lightunplated'):
        put(f'Carre44.targetsize-{s}{kind}.png', s, s, s)
P
cd "$DIR"
export MSYS_NO_PATHCONV=1
"$OUTILS/makepri.exe" createconfig /cf ../pri.xml /dq fr-FR /o >/dev/null
"$OUTILS/makepri.exe" new /pr . /cf ../pri.xml /of resources.pri /o >/dev/null
"$OUTILS/makeappx.exe" pack /d . /p "$(cygpath -w "$SORTIE")" /o | tail -2
ls -la "$SORTIE"
