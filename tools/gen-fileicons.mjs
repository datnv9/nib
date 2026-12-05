// Dev-only generator (NOT part of the shipped binary).
// usage: node tools/gen-fileicons.mjs <path-to-npm-package material-icon-theme (unpacked "package")>
// Reads the theme's own mapping JSON (dist/material-icons.json), keeps only the icons reachable from the curated
// probe lists below (plus every alias of those icons), copies the minified SVGs to assets/fileicons/ and emits
// crates/nib/src/fileicons_table.rs (sorted slices, binary search at runtime, no phf).
import fs from 'node:fs';
import path from 'node:path';
const pkg = process.argv[2];
if (!pkg) { console.error('usage: node gen-fileicons.mjs <package-dir>'); process.exit(2); }
const root = path.resolve(import.meta.dirname, '..');
const m = JSON.parse(fs.readFileSync(path.join(pkg, 'dist/material-icons.json'), 'utf8'));
const ver = JSON.parse(fs.readFileSync(path.join(pkg, 'package.json'), 'utf8')).version;
const ICONS = path.join(pkg, 'icons');

const exts = `rs toml lock js mjs cjs ts tsx jsx json jsonc md mdx yaml yml html htm css scss sass less py pyi go java kt kts c h cpp cc cxx hpp hh cs php rb sh bash zsh fish ps1 psm1 bat cmd sql xml svg png jpg jpeg gif ico webp bmp pdf zip 7z tar gz tgz rar xz exe dll so dylib msi log csv tsv txt env vue svelte lua swift dart r jl scala ex exs erl hs clj zig nim pl pm tex ini cfg conf properties gradle cmake mk proto graphql gql wasm bin dat db sqlite lib o a obj jar class apk iso mp3 wav flac ogg mp4 mkv avi mov webm ttf otf woff woff2 eot doc docx xls xlsx ppt pptx key patch diff d.ts test.ts spec.ts test.js spec.js test.tsx stories.tsx map min.js astro tf tfvars sol vim nix lock.json razor cshtml http rst org ipynb`.split(/\s+/);
const names = `Dockerfile docker-compose.yml docker-compose.yaml compose.yaml .dockerignore Makefile .gitignore .gitattributes .gitmodules .gitkeep LICENSE LICENSE.md LICENSE.txt COPYING README README.md CHANGELOG.md CONTRIBUTING.md CODE_OF_CONDUCT.md package.json package-lock.json yarn.lock pnpm-lock.yaml bun.lockb bun.lock Cargo.toml Cargo.lock rust-toolchain.toml tsconfig.json jsconfig.json .env .env.local .env.example .editorconfig .prettierrc .eslintrc.json eslint.config.js vite.config.ts vite.config.js webpack.config.js rollup.config.js tailwind.config.js babel.config.js jest.config.js .babelrc .npmrc .nvmrc go.mod go.sum requirements.txt pyproject.toml Pipfile setup.py CMakeLists.txt build.gradle pom.xml Gemfile Rakefile composer.json Procfile .gitlab-ci.yml Jenkinsfile .travis.yml vercel.json netlify.toml robots.txt favicon.ico index.html deno.json nodemon.json .htaccess nginx.conf AUTHORS SECURITY.md TODO .clang-format .flake8 pubspec.yaml deno.lock`.split(/\s+/);
const folders = `src lib libs docs doc documentation test tests __tests__ spec e2e node_modules .git .github .gitlab .vscode .idea assets images img icons public static build dist out target bin obj release debug config configs .config scripts script components component pages views layouts hooks utils util helpers store stores services api routes controllers models model middleware types interfaces styles css fonts audio video examples example demo samples benchmarks bench tools plugins vendor third_party packages crates .cargo migrations db database data temp tmp cache logs log coverage docker .docker .husky ci .circleci tasks templates themes locales i18n lang resources app apps core common shared server client frontend backend mobile android ios web windows linux macos wasm .claude`.split(/\s+/);

const icons = new Set(['file', 'folder', 'folder-open']);
const fileSets = { e: new Set(), n: new Set() };
const low = (o) => Object.fromEntries(Object.entries(o).map(([k, v]) => [k.toLowerCase(), v]));
const FE = low(m.fileExtensions), FN = low(m.fileNames), FD = low(m.folderNames), FDX = low(m.folderNamesExpanded);
const fileIconNames = new Set();
for (const e of exts) { const i = FE[e]; if (i) fileIconNames.add(i); else console.error('no ext icon:', e); }
for (const n of names) { const i = FN[n.toLowerCase()] ?? FE[n.replace(/^\./, '').toLowerCase()]; if (i) fileIconNames.add(i); else console.error('no name icon:', n); }
for (const i of fileIconNames) icons.add(i);
const folderIconNames = new Set();
for (const f of folders) { const c = FD[f], o = FDX[f]; if (c && o) { folderIconNames.add(c); folderIconNames.add(o); } else console.error('no folder icon:', f); }
for (const i of folderIconNames) icons.add(i);

const pick = (obj, set) => Object.entries(obj).filter(([, v]) => set.has(v)).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
const ext = pick(FE, fileIconNames), nam = pick(FN, fileIconNames), lang = pick(low(m.languageIds), fileIconNames);
const dirs = Object.entries(FD).filter(([k, v]) => folderIconNames.has(v) && FDX[k] && folderIconNames.has(FDX[k])).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));

const list = [...icons].sort();
const idx = new Map(list.map((n, i) => [n, i]));
const need = (n) => { if (!idx.has(n)) throw new Error('icon missing ' + n); return idx.get(n); };

const outDir = path.join(root, 'assets/fileicons');
fs.mkdirSync(outDir, { recursive: true });
for (const f of fs.readdirSync(outDir)) if (f.endsWith('.svg')) fs.unlinkSync(path.join(outDir, f));
let bytes = 0;
const minify = (s) => {
  s = s.replace(/<\?xml[^>]*\?>/g, '').replace(/<!--[\s\S]*?-->/g, '').replace(/>\s+</g, '><').trim();
  for (const [, id] of [...s.matchAll(/\sid="([^"]*)"/g)]) if (!s.includes('#' + id)) s = s.replace(` id="${id}"`, '');
  return s;
};
for (const n of list) {
  const svg = minify(fs.readFileSync(path.join(ICONS, n + '.svg'), 'utf8'));
  if (/href="(?!#)|<image|<script|<style|@import|url\((?!#)/i.test(svg)) throw new Error('unsafe svg ' + n);
  fs.writeFileSync(path.join(outDir, n + '.svg'), svg);
  bytes += svg.length;
}
const q = (s) => JSON.stringify(s);
let rs = `// @generated by tools/gen-fileicons.mjs from material-icon-theme ${ver} (MIT). Do not edit.\n`;
rs += `pub static ICON_NAMES: &[&str] = &[${list.map(q).join(', ')}];\n`;
rs += `pub static ICON_SVG: &[&[u8]] = &[\n${list.map((n) => `    include_bytes!("../../../assets/fileicons/${n}.svg"),`).join('\n')}\n];\n`;
rs += `pub const FILE: u16 = ${need('file')};\npub const FOLDER: u16 = ${need('folder')};\npub const FOLDER_OPEN: u16 = ${need('folder-open')};\n`;
rs += `pub static EXT: &[(&str, u16)] = &[${ext.map(([k, v]) => `(${q(k)}, ${need(v)})`).join(', ')}];\n`;
rs += `pub static NAME: &[(&str, u16)] = &[${nam.map(([k, v]) => `(${q(k)}, ${need(v)})`).join(', ')}];\n`;
rs += `pub static LANG: &[(&str, u16)] = &[${lang.map(([k, v]) => `(${q(k)}, ${need(v)})`).join(', ')}];\n`;
rs += `/// folder name -> (closed icon, open icon)\npub static DIR: &[(&str, u16, u16)] = &[${dirs.map(([k, v]) => `(${q(k)}, ${need(v)}, ${need(FDX[k])})`).join(', ')}];\n`;
fs.writeFileSync(path.join(root, 'crates/nib/src/fileicons_table.rs'), rs);

const lic = fs.readFileSync(path.join(pkg, 'LICENSE'), 'utf8').trim();
fs.writeFileSync(path.join(outDir, 'THIRD-PARTY-NOTICES.md'), `# Third-party notices

## File and folder icons

The SVG icons in this directory and the extension/filename/folder mapping tables derived from them are taken from
**Material Icon Theme** ${ver} by Material Extensions
(https://github.com/material-extensions/vscode-material-icon-theme, npm package \`material-icon-theme\`),
licensed under the MIT License. Only the icons Nib uses are included (files are minified, otherwise unmodified).
Language and product logos remain the property of their respective owners.

${lic}
`);
console.log(JSON.stringify({ icons: list.length, svgBytes: bytes, ext: ext.length, names: nam.length, lang: lang.length, dirs: dirs.length }));
