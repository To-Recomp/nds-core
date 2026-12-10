# nds-core

Moteur Nintendo DS en Rust, conçu pour servir de base à des projets de recompilation statique
(`tetra-rapt-recomp` : Zelda Phantom Hourglass, `choo-choo-recomp` : Zelda Spirit Tracks).
Il contient un interpréteur ARM, un BIOS émulé en HLE, le matériel, et un lifter qui traduit le
code ARM d'une ROM en Rust. Détails de conception : [`docs/DESIGN.md`](docs/DESIGN.md).

## Crates

- `crates/nds` : la machine (`Nds`) : CPU ARM9 (ARMv5TE) et ARM7 (ARMv4T) ARM+Thumb, BIOS HLE, bus et
  mémoire, IRQ/timers/DMA/IPC, cartouche et sauvegarde, SPI (tactile, firmware), RTC, GPU 2D (deux
  moteurs), GPU 3D (géométrie + rasteriseur logiciel), SPU (16 canaux). Expose le trait `CodeProvider`
  (`find(cpu, pc, page_hash) -> Option<BlockFn>`) par lequel du code recompilé remplace l'interpréteur.
- `crates/nds-lift` : lifter ARM/Thumb → Rust (bibliothèque + binaire `nds-lift`). Parcourt le binaire
  ARM9, les overlays et l'ARM7, et émet une fonction Rust par bloc de base ainsi qu'une table
  `(pc, hash de page 4 Ko) -> bloc` implémentant `CodeProvider`.
- `crates/nds-frontend` : fenêtre (winit + softbuffer), audio (cpal), clavier/souris, mode headless
  (PNG, scripts d'entrées, WAV) et binaire `nds-run`.
- `crates/lift-smoke` : banc d'essai qui génère le fournisseur depuis `NDS_ROM` et compare
  interpréteur et code recompilé (vitesse, sorties identiques).

## Principes

- Les blocs recompilés ont la même ABI que l'interpréteur (`fn(&mut Cpu, &mut Bus) -> u32` renvoie le
  prochain pc) : les deux modes sont interchangeables bloc par bloc, ce qui gère overlays, code
  auto-modifiant et pcs non liftés (la validité est vérifiée par hash de page).
- Le code généré dérive de données protégées : il est produit dans `OUT_DIR` par les dépôts de jeu et
  n'est jamais commité. Aucune ROM n'est distribuée.

## Utilisation

Les dépôts de jeu dépendent de ce dépôt par chemin (`../nds-core`). Lancer directement une ROM sur
l'interpréteur :

```sh
cargo run --release -p nds-frontend --bin nds-run -- jeu.nds
cargo run --release -p nds-frontend --bin nds-run -- jeu.nds --headless --frames 600 --dump-dir /tmp/frames
```

Commandes : flèches, `Z`=A, `X`=B, `A`=Y, `S`=X, `Q`=L, `W`=R, `Entrée`=Start, `Maj` droite=Select,
clic gauche sur l'écran du bas = stylet.
