# Nib

Trình soạn thảo native, nhỏ và nhanh cho Windows, làm đúng một việc: mở nhanh một dự án để con người REVIEW những gì AI agent đã làm.

Bản tiếng Anh: [README.md](README.md). Chi tiết (tiếng Anh): [docs/install.md](docs/install.md), [docs/architecture.md](docs/architecture.md), [docs/web-remote.md](docs/web-remote.md).

Phiên bản 0.1.0 (chưa phát hành chính thức). Windows 10/11, x64.

## Vì sao có Nib

Agent giờ viết phần lớn code. Việc của con người chuyển từ gõ code sang review: mở repo, đọc file, xem diff, giữ phần tốt, bỏ phần xấu. IDE đầy đủ quá nặng cho việc này: nạp extension, lập chỉ mục, chạy language server, mở mất vài giây.

Nib chỉ phục vụ vòng review:

- Mở thư mục hoặc file gần như tức thì. File được mmap nên file rất lớn mở được mà không phải đọc hết.
- Đọc text có tô màu cú pháp, tìm kiếm, xem thay đổi git.
- Chấp nhận hoặc loại bỏ thay đổi theo file, hunk hoặc từng dòng (stage / unstage / reject).
- Review từ điện thoại qua web view khi không ngồi ở máy: diff có màu cú pháp, stage / commit, giải xung đột merge (giữ ours / theirs / cả hai).
- Một file thực thi native viết bằng Rust + GPUI. Không Electron, không extension host.

Không nằm trong mục tiêu (cố ý không làm):

- Chạy hoặc debug code: không có nút run, debugger, task runner.
- Extension hoặc plugin.
- Language server: không autocomplete, không go-to-definition, không chẩn đoán lỗi, không refactor.
- Thay thế IDE hằng ngày hay VS Code. Có sửa file (gõ, undo, tìm/thay, lưu) nhưng ở mức cơ bản.
- Đa nền tảng. Hiện chỉ Windows (terminal dùng ConPTY, xem HTML dùng WebView2, menu chuột phải là COM của Windows).
- Thao tác git ngoài review: không commit, push, pull, branch, merge UI. Chỉ stage, unstage, reject, discard (cộng với màn hình merge 3 chiều cho file xung đột).

## Tính năng

Xem và sửa
- Xem file lớn bằng mmap với chỉ mục dòng song song; sửa bằng rope buffer có undo/redo và lưu nguyên tử. Phát hiện file đã đổi trên đĩa.
- Tìm / thay trong file (hoa thường, nguyên từ, regex, giữ kiểu chữ), tìm trong thư mục có include/exclude và theo .gitignore, đi tới dòng.
- Tab nằm trên thanh tiêu đề. Thanh tab cuộn ngang khi đầy, không che nút cửa sổ. Ctrl+P (hoặc nút mũi tên cuối thanh tab) mở danh sách tìm kiếm tab đang mở và file trong thư mục dự án.
- Nhiều pane: tối đa 3 pane ngang (chia, chuyển focus, gộp).
- Giao diện sáng, tối hoặc theo hệ thống (bảng màu VS Code Dark Modern / Light Modern). Màu cú pháp Dark Modern đang được chỉnh trong đợt hiện tại.
- Thanh trạng thái cho phép đổi thủ công ngôn ngữ của file.

Tô màu cú pháp
- Ngữ pháp tree-sitter cho Rust, JavaScript, TypeScript, TSX, JSON, Python, Go, C, Java, HTML, CSS, Bash, PowerShell, PHP, Ruby, Lua, YAML, TOML, Markdown, Dockerfile, XML, INI. File trên 1 MB dùng bộ lexer nhẹ hơn. SQL, C++, C# dùng lexer có sẵn, trừ khi build với feature `grammar-sql`, `grammar-cpp`, `grammar-csharp` (mỗi cái thêm 5 đến 9,5 MB).

Cây thư mục
- Cây nạp lười (mỗi lần mở chỉ đọc một cấp, không quét đệ quy), icon theo đuôi file và tên thư mục đặc biệt, màu và huy hiệu trạng thái git.
- Menu chuột phải: Open, Open to the Side, Reveal in File Explorer, Select for Compare / Compare with Selected, Copy Path, Copy Relative Path, Rename (F2), Delete (vào Thùng rác), New File, New Folder, Find in Folder, Open in Integrated Terminal.

Review thay đổi git
- Danh sách Changes ở sidebar; diff dạng split hoặc unified cho từng file, xem phần thay đổi (bấm để mở rộng đoạn bị gập) hoặc toàn bộ file. Chuột phải một mục: mở diff hoặc file, Reveal in Files (chuyển sang cây thư mục, mở sẵn các thư mục cha), stage, discard.
- Stage / unstage / reject các dòng đã chọn, stage all / unstage all, discard cả file (có xác nhận).
- Màn hình merge 3 chiều (ours | result | theirs) cho xung đột.
- Blame kiểu GitLens: blame inline ở dòng hiện tại, cột blame tùy chọn, thẻ chi tiết commit khi rê chuột. Chạy ngoài luồng UI, chỉ trong repo bạn đã tin cậy.
- So sánh hai file bất kỳ, trong hoặc ngoài repo.
- Git gọi qua CLI, với cấu hình repo bị vô hiệu hóa (không fsmonitor, external diff, textconv, hook, pager).

Xem trước
- Markdown (vẽ native), gồm khối Mermaid.
- HTML trong WebView2 nhúng (chặn mạng, mặc định tắt script).
- Sơ đồ Mermaid (`.mmd`, `.mermaid`, khối trong md).
- Ảnh (vừa khung, zoom, kéo, nền caro cho vùng trong suốt), SQLite chỉ đọc (bảng, lưới phân trang, schema, truy vấn chỉ đọc), lưới CSV / TSV, cây thu gọn được cho JSON / JSONC / JSONL / YAML / TOML.

Terminal
- Terminal tích hợp (ConPTY, Ctrl+`), chỉ thức khi có output; "Open in Integrated Terminal" từ menu thư mục.
- Nhiều terminal: tab (`+`, Ctrl+Shift+`, Ctrl+Tab để chuyển) và chia pane cạnh nhau trong một tab (`◫`, Ctrl+Shift+5). Bấm vào pane để chọn. Chuột phải sao chép phần đang chọn, không có thì dán (cũng Ctrl+Shift+C / Ctrl+Shift+V, Shift+Insert).

Tích hợp Windows
- Chuột phải: "Open with Nib" cho file, "Open folder in Nib" cho thư mục (menu cấp cao nhất của Windows 11, có menu cổ điển dự phòng).
- Tùy chọn thêm vào PATH của người dùng (không cần admin).
- Editor mặc định: `nib --associate` hoặc Help > Default Editor for Code Files… đăng ký khoảng 120 loại tệp code/văn bản để nhấp đúp mở thẳng bằng Nib (theo người dùng, không cần admin; `--unassociate` gỡ và trả lại mặc định cũ). Windows giữ quyền quyết định cuối: loại tệp bạn đã chọn app khác, hoặc nhiều app cùng nhận, thì bạn tự chuyển trong Settings > Default apps > Nib hoặc ở hộp "Select an app" hiện một lần. Script chạy khi nhấp đúp (.py, .js, .ps1, .bat...) và loại tệp của trình duyệt/Excel giữ nguyên; Nib chỉ có trong Open with.

Web view (cho agent và điện thoại)
- `nib serve`, `nib preview`, `nib changes`: giao diện web bảo vệ bằng token (`--read-only` để chỉ xem). Xem [docs/web-remote.md](docs/web-remote.md).

## Phím tắt

| Phím | Tác dụng |
|---|---|
| Ctrl+S | Lưu |
| Ctrl+W | Đóng tab |
| Ctrl+F / Ctrl+H | Tìm / Thay |
| Ctrl+Shift+F | Tìm trong thư mục |
| F3 / Shift+F3 | Kết quả kế / trước |
| Alt+C / Alt+W / Alt+R / Alt+P (trong ô tìm) | Hoa thường / nguyên từ / regex / giữ kiểu chữ |
| Ctrl+G | Đi tới dòng |
| Ctrl+\ | Chia editor sang phải |
| Ctrl+1, 2, 3 | Focus pane 1, 2, 3 |
| Ctrl+K rồi Ctrl+Trái / Phải | Focus pane trước / sau |
| Ctrl+` | Hiện / ẩn terminal |
| Ctrl+Shift+` / Ctrl+Shift+5 | Tab terminal mới / chia terminal |
| Ctrl+A, C, X, V, Z, Y (Ctrl+Shift+Z) | Chọn hết, copy, cắt, dán, undo, redo |
| F2 / Del (trong cây) | Đổi tên / xóa |
| Alt+F, E, V, G, T, H | Mở menu File, Edit, View, Git, Terminal, Help |
| + / - / 0 / 1 (tab ảnh) | Phóng to / thu nhỏ / vừa khung / 100% |
| Ctrl+P | Nhảy tới tab / file (tìm trong tab đang mở và file dự án) |

## Bắt đầu nhanh

1. Tải `nib-<version>-windows-x64.zip` ở trang GitHub Releases (đối chiếu với file `.sha256`), giải nén, hoặc tự build. `nib.exe` là một file độc lập; xem [docs/install.md](docs/install.md).
2. Chạy, rồi File > Open Folder. Hoặc từ terminal: `nib C:\duong\dan\du-an`.
3. Tùy chọn: `nib --install-menu --add-to-path` để có menu chuột phải và lệnh `nib` trong PATH.

Build từ mã nguồn:

```
cargo build --release --workspace
```

Toolchain được ghim trong `rust-toolchain.toml`. Kết quả: `target\release\nib.exe`.

## Linux / macOS

Bản phát hành còn có `nib-<version>-linux-x64.tar.gz` (`nib`, `nib-web`, `nib.desktop`, `nib.png`) và cho macOS: `nib-<version>-macos-arm64-app.zip` / `macos-x64-app.zip` (`Nib.app`) cùng file `.tar.gz` chứa binary. Đối chiếu từng file với `.sha256`.

- Linux: cần glibc 2.35 trở lên (Ubuntu 22.04, Debian 12 hoặc mới hơn), driver GPU Vulkan hoặc GL và các gói chạy `libxcb1 libxkbcommon0 libxkbcommon-x11-0` (`nib-web` không cần gói nào trong số đó). Giải nén, chạy `./nib`. `nib --associate` ghi `~/.local/share/applications/nib.desktop` (và icon) rồi đặt Nib làm editor mặc định qua `xdg-mime`; `nib uninstall` hoàn tác. Cần git trong PATH (`nib setup git` in lệnh cài). Để build cần: `build-essential pkg-config clang cmake libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libx11-xcb-dev libwayland-dev libfontconfig-dev libfreetype-dev libssl-dev libzstd-dev` (tên gói Ubuntu/Debian), rồi `cargo build --release -p nib -p nib-web`.
- macOS: giải nén `Nib.app` và kéo vào Applications. Bản build chưa ký, chưa notarize: lần đầu bấm chuột phải > Open, hoặc `xattr -dr com.apple.quarantine Nib.app`. Cài đặt và dữ liệu nằm ở `~/Library/Application Support/Nib`. Build từ mã nguồn: `cargo build --release -p nib -p nib-web`.
- Phím tắt: trên macOS dùng Cmd thay cho Ctrl ở các bảng trên (Cmd+Q thoát). Terminal vẫn dùng Ctrl thật.
- Không có ngoài Windows: menu chuột phải của Explorer, Add to PATH (tự đặt `nib` vào PATH), xem trước HTML/Mermaid nhúng trong app (HTML mở bằng trình duyệt; Mermaid hiện ghi chú). Editor mặc định: Linux qua `nib --associate`; macOS dùng Finder > Get Info > Open with > Change All.
- Xoá file đưa vào thùng rác qua `gio trash` / `trash-put` (Linux) hoặc Finder (macOS); không có công cụ nào thì Nib từ chối, không xoá vĩnh viễn.
- Bản macOS tác giả chưa chạy thử; chỉ do GitHub Actions build và kiểm thử.

## Quy trình review

1. Chờ agent xong. Mở dự án trong Nib (chuột phải thư mục, hoặc `nib .`).
2. Chuyển sidebar sang Changes. Bấm một file để mở diff (Changes / Full file ở trên cùng chuyển giữa phần thay đổi và toàn bộ file).
3. Đọc từng hunk. Chọn dòng rồi Stage selection để chấp nhận, hoặc Reject selection để bỏ. Stage all để chấp nhận tất cả, Discard file để bỏ thay đổi chưa stage của file.
4. Dùng blame để biết dòng nào là lịch sử đã commit, dòng nào chưa commit.
5. Dùng Compare để so hai file bất kỳ.
6. Commit bằng công cụ git quen dùng; Nib không commit.

Agent hoặc script có thể dùng `nib changes` và `nib preview` để lấy link review tương tự trong trình duyệt, kể cả trên điện thoại.

## Dòng lệnh

```
nib [PATH...]                       mở file/thư mục trong editor
nib serve [PATH...] [options]       chạy web view (mặc định: thư mục hiện tại, 127.0.0.1)
nib preview PATH [--line N] [--diff] [--changes] [--json]
nib changes [DIR] [--json]          link review thay đổi git của DIR
nib status [--json]                 liệt kê server đang chạy
nib stop [--port N]                 dừng server (hoặc: nib serve --stop)
nib setup git [--winget | --status] lấy git khi máy chưa có (MinGit portable cạnh nib.exe)
nib uninstall [--yes]               gỡ menu, PATH và mọi tệp nib tạo ra; chỉ còn nib.exe
nib --version | help
tùy chọn serve: --addr IP  --port N  --lan  --tailscale  --ttl 8h  --idle-timeout D  --background  --json
                --token T  --allow-secrets-files  --trust-git  --log FILE
nib --install-menu | --uninstall-menu | --purge | --status
nib --add-to-path | --remove-path | --path-status
nib --associate | --unassociate [--force] | --assoc-status
```

Mã thoát: 0 ok, 1 lỗi, 2 sai cú pháp. Đầu ra cho máy: thêm `--json`.

### Đoạn dán cho agent

Dán vào AGENTS.md hoặc CLAUDE.md:

```
## Showing the human what to review
Nib is installed. Do not paste long diffs into chat. Give the human a link instead.
Full recipes: run `nib help agents` (or `nib agents`).
- Changed files for review:   nib changes --json
- A specific file and line:   nib preview path/to/file --line 42 --json
- A specific file's diff:     nib preview path/to/file --diff --json
Each command prints one JSON line with a "url" field (it starts a loopback server if none runs).
Show that url to the human. The server expires after 8 hours. Add --read-only when the human only wants to look.
Human on a phone / another device: add --tailscale to the same command (127.0.0.1 links only work on this PC).
Stop it when finished: nib stop
Never print or log the token part of the url (?t=...) anywhere except to the human who asked.
```

## Giấy phép

MIT, xem [LICENSE](LICENSE). Tài sản của bên thứ ba giữ giấy phép riêng (icon file: `assets/fileicons/THIRD-PARTY-NOTICES.md`; Mermaid: `crates/nib-web/assets/vendor/LICENSE-mermaid`).

## Hạn chế đã biết

- Mục tiêu chính là Windows 10/11 x64. Có bản Linux (x86_64) và macOS (xem "Linux / macOS"); macOS chưa kiểm tay.
- Chưa có trình cài đặt, chưa ký số; bản phát hành là zip portable kèm checksum SHA256. Xem mục "Packaging gaps" trong [docs/install.md](docs/install.md). Exe chưa ký có thể bị SmartScreen cảnh báo.
- Mục chuột phải cấp cao nhất của Windows 11 cần bật Developer Mode (không cần admin, không cần chứng chỉ). Nếu không, hoặc trên Windows 10, Nib dùng menu cổ điển (nằm trong "Show more options" ở Windows 11).
- Xem trước HTML và Mermaid trong app cần WebView2 Runtime. Thiếu thì chỉ các preview đó báo không dùng được; phần còn lại vẫn chạy.
- Runtime C được liên kết tĩnh (`.cargo/config.toml`), không cần cài Visual C++ Redistributable.
- Editor cơ bản: không multi-cursor, không code folding, không autocomplete, không LSP, không kiểm tra chính tả.
- Tô màu tree-sitter chỉ cho file tối đa 1 MB; file lớn hơn dùng lexer đơn giản.
- Chế độ ghi (stage, unstage, discard, commit, sửa file văn bản, giải xung đột merge; không bao giờ có terminal) bật mặc định với `nib serve` trên localhost và `--tailscale` (link `nib preview` / `nib changes` chỉ đọc, trừ khi thêm `--allow-edit`); `--read-only` để tắt, `--lan` luôn chỉ đọc. Trình duyệt phải bấm "Enable editing" rồi nhập mã arm mà server in ra (`EDIT ENABLED - arm code: XXXX-XXXX`, cũng nằm trong `arm-code-<port>.txt` ở thư mục dữ liệu của Nib); mã không bao giờ gửi qua HTTP nên token trong link chỉ đọc được. Với `--tailscale`, thiết bị Tailscale của chính bạn (cùng người dùng theo `tailscale whois`, không gắn tag, không được chia sẻ vào) không cần mã, trong 30 phút không thao tác / tối đa 8 giờ; người khác vẫn cần mã. Khi dùng mã: 15 phút không thao tác, tối đa 60 phút tính từ lần arm đầu tiên, mỗi lúc chỉ một phiên được arm. Mọi thao tác ghi được ghi thành một dòng JSON vào `audit.log` trong thư mục dữ liệu của Nib. `--lan` là HTTP thường.
- Tính năng git cần git. Máy chưa có: app đề nghị tải Git portable (MinGit chính thức, kiểm SHA-256) vào `nib-git\` cạnh `nib.exe`, hoặc Help > Get Git…, hoặc `nib setup git`; dự phòng là winget (Git for Windows cho cả máy). Blame và thao tác ghi chỉ hoạt động trong repo bạn đã đánh dấu tin cậy trong app.
- Menu chuột phải, PATH và "Delete all data" ghi registry và PATH người dùng; hoàn tác được bằng `--uninstall-menu`, `--remove-path`. `nib uninstall` (giống "Delete all data", `--purge`) gỡ hết những thứ đó cùng mọi tệp nib tạo hoặc tải về, chỉ còn `nib.exe`.
- Kiểm thử chủ yếu tự động kèm ảnh chụp trên một máy (Windows 11 build 26300). Một số hộp thoại và màn hình giao diện sáng chưa được kiểm tay.
