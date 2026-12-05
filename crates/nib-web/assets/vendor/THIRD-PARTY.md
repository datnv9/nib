# Third-party code bundled in nib-web assets

## mermaid

- Name: mermaid (npm package `mermaid`)
- Version: 12.4.1
- Licence: MIT (see LICENSE-mermaid)
- File: `mermaid.min.js` = `package/dist/mermaid.min.js` from the tarball, unmodified (IIFE build, global `mermaid`)
- Source: https://registry.npmjs.org/mermaid/-/mermaid-12.4.1.tgz
- Tarball integrity (npm registry `dist.integrity`, verified locally):
  `sha512-8uCLCSeow+N6CrNzAB54lbNFipC1DOPXZeOTeSlfvJaNUohg0A9eebmJNxs4Ik/OyEDqmF2thvyCzkwkmNnTtg==`
- Upstream: https://github.com/mermaid-js/mermaid
- Used only inside the sandboxed frame served at `/frame/<cap>/mermaid` (opaque origin, no network).
