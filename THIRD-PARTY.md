# Third-party code

## Instant Meshes

`src/quadfield.rs` is a Rust port of the core of Instant Meshes (https://github.com/wjakob/instant-meshes). Its licence:

```
Copyright (c) 2015 Wenzel Jakob, Daniele Panozzo, Marco Tarini,
and Olga Sorkine-Hornung. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its contributors
   may be used to endorse or promote products derived from this software
   without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

You are under no obligation whatsoever to provide any bug fixes, patches, or
upgrades to the features, functionality or performance of the source code
("Enhancements") to anyone; however, if you choose to make your Enhancements
available either publicly, or directly to the authors of this software, without
imposing a separate written license agreement for such Enhancements, then you
hereby grant the following license: a non-exclusive, royalty-free perpetual
license to install, use, modify, prepare derivative works, incorporate into
other computer software, distribute, and sublicense such enhancements or
derivative works thereof, in binary and source code form.
```

## Icons

`assets/icons` and `assets/ui_icons` hold Material Symbols and Material Design Icons by Google, under the Apache License 2.0
(full text in `assets/icons/LICENSE-APACHE-2.0.txt`). Their fill colour was changed so egui can tint them. The icons were
fetched from Iconify (https://iconify.design); each folder's `LICENSE.txt` says which set it came from.

## Matcaps

`assets/matcaps` holds four 256 px matcaps from https://github.com/nidorx/matcaps. That collection carries no licence and
says the images were gathered from ZBrush sites, their original authors unknown; `assets/matcaps/SOURCE.md` names each one.
They are shown in the 3D views only, never written into exported files.

## Fonts

egui's default fonts are compiled into the program through the `epaint_default_fonts` crate: Ubuntu-Light (Ubuntu Font
Licence 1.0), Hack, Noto Emoji and emoji-icon-font (MIT and SIL Open Font Licence 1.1, as the crate lists them). Their licence texts are in
that crate (https://github.com/emilk/egui/tree/main/crates/epaint_default_fonts).

## Rust crates

Geode links Rust crates from crates.io, all under permissive licences (MIT, Apache-2.0, BSD, Zlib, ISC, Unlicense or
combinations of them; where a crate offers a choice, the permissive one is taken). Among them: egui and eframe, wgpu and
naga, rayon, serde, image, exr (BSD-3-Clause), gltf, tobj, mikktspace, ufbx (MIT or Unlicense) and xatlas-rs-v2 (MIT,
which wraps the xatlas library). `Cargo.lock` lists every crate and version; `cargo metadata` prints each one's licence.

## Test mesh

`assets/test/monkey.fbx` is Blender's default "Suzanne" monkey mesh.
