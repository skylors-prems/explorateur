// Durées mesurées, en secondes. Voir « Comment c'est mesuré ».
const MESURES = [
  { titre: "Copier 1 000 petits fichiers", detail: "un dossier de mods, un projet", eux: 12.6, nous: 0.63, fois: 20 },
  { titre: "Décompresser 1 000 petits fichiers", detail: "un .zip de mods ou de textures", eux: 9.5, nous: 0.64, fois: 15 },
  { titre: "Décompresser 12 gros fichiers", detail: "un .zip qui donne 480 Mo", eux: 4.6, nous: 0.3, fois: 15 },
];
const METHODE = "Mesuré le 28 décembre 2026 sur un PC portable : Core i5-11400H, SSD NVMe, Windows 11, antivirus Defender actif. Chaque travail est fait trois fois de chaque côté, en alternant, et la valeur affichée est celle du milieu. En face, c'est le moteur de copie et de décompression de l'Explorateur Windows, appelé sans sa fenêtre de progression. Petits fichiers : de 2 à 16 Ko chacun. Sur ton PC, les durées changeront ; l'écart est plus faible sur un disque dur classique ou une clé USB.";
const TOTAL = 1000;
const sec = (v) => v.toLocaleString("fr-FR", { minimumFractionDigits: 1, maximumFractionDigits: 1 }) + "\u00a0s";
const $ = (s) => document.querySelector(s);

// ---- barres
$("[data-mesures]").innerHTML = MESURES.map((m) => {
  const max = Math.max(...MESURES.map((x) => x.eux));
  const barre = (cls, nom, v) => `<div class="barre ${cls}"><i style="width:calc((100% - 200px) * ${(v / max).toFixed(4)})"></i><span>${sec(v)} ${nom}</span></div>`;
  return `<div class="mesure"><h3>${m.titre}<span>${m.detail}</span></h3><strong>${m.fois}×<span>plus vite</span></strong><div class="barres">${barre("nous", "Explorateur", m.nous)}${barre("eux", "Windows", m.eux)}</div></div>`;
}).join("");
$("[data-methode]").textContent = METHODE;

// ---- course en temps réel
const { eux, nous } = MESURES[0];
const pistes = [
  { nom: "nous", duree: nous, plein: "#ffd23f" },
  { nom: "eux", duree: eux, plein: "#ffffff" },
].map((p) => ({ ...p, toile: $(`[data-piste=${p.nom}]`), temps: $(`[data-temps=${p.nom}]`), faits: -1 }));

function grille(p) {
  const r = p.toile.getBoundingClientRect(), d = window.devicePixelRatio || 1;
  p.toile.width = Math.round(r.width * d);
  p.toile.height = Math.round(r.height * d);
  p.colonnes = r.width > r.height ? 40 : 25;
  p.pas = p.toile.width / p.colonnes;
  p.faits = -1;
}

function dessine(p, t) {
  const faits = Math.min(TOTAL, Math.floor((t / p.duree) * TOTAL));
  p.temps.textContent = sec(Math.min(t, p.duree));
  if (faits === p.faits) return;
  const c = p.toile.getContext("2d"), cote = p.pas * 0.74;
  const debut = faits > p.faits && p.faits >= 0 ? p.faits : 0;
  if (!debut) c.clearRect(0, 0, p.toile.width, p.toile.height);
  for (let i = debut; i < (debut ? faits : TOTAL); i++) {
    c.fillStyle = i < faits ? p.plein : "rgba(255,255,255,.17)";
    const x = (i % p.colonnes) * p.pas, y = Math.floor(i / p.colonnes) * p.pas;
    c.clearRect(x, y, p.pas, p.pas);
    c.beginPath();
    c.roundRect(x + (p.pas - cote) / 2, y + (p.pas - cote) / 2, cote, cote, cote * 0.22);
    c.fill();
  }
  p.faits = faits;
}

let depart = 0, image = 0, dernier = 0;
function tourne(maintenant) {
  dernier = (maintenant - depart) / 1000;
  pistes.forEach((p) => dessine(p, dernier));
  if (dernier < eux) image = requestAnimationFrame(tourne);
}
function lance() {
  cancelAnimationFrame(image);
  pistes.forEach(grille);
  // Sans animations : l'instant où Explorateur a fini.
  if (matchMedia("(prefers-reduced-motion: reduce)").matches) {
    dernier = nous;
    return pistes.forEach((p) => dessine(p, nous));
  }
  depart = performance.now();
  image = requestAnimationFrame(tourne);
}
$("[data-rejouer]").addEventListener("click", lance);
let largeur = innerWidth;
addEventListener("resize", () => {
  if (innerWidth === largeur) return;
  largeur = innerWidth;
  pistes.forEach((p) => { grille(p); dessine(p, dernier); });
});
$("[data-m=rang]").textContent = Math.floor((nous / eux) * TOTAL);
lance();
