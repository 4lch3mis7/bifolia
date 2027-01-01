#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
OUT_GIF="${REPO_ROOT}/docs/preview.gif"
MAX_BYTES=5000000 # 5 MB

FROM_VIDEO=""
PDF_PATH=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        --from-video)
            FROM_VIDEO="$2"
            shift 2
            ;;
        -o|--output)
            OUT_GIF="$2"
            shift 2
            ;;
        -h|--help)
            cat << 'EOF'
Usage:
  scripts/make-preview-gif.sh [PDF_PATH]
  scripts/make-preview-gif.sh --from-video <file.mp4|webm>

Options:
  --from-video FILE   Encode an existing screen recording instead of running demo-capture
  -o, --output PATH   Output GIF path (default: docs/preview.gif)
  -h, --help          Show this help
EOF
            exit 0
            ;;
        *)
            PDF_PATH="$1"
            shift
            ;;
    esac
done

command -v ffmpeg >/dev/null 2>&1 || { echo "ffmpeg is required" >&2; exit 1; }

TMP_DIR="$(mktemp -d)"
cleanup() {
    rm -rf "${TMP_DIR}"
}
trap cleanup EXIT

mkdir -p "$(dirname "${OUT_GIF}")"

generate_sample_pdf() {
    local dest="$1"
    python3 - "$dest" << 'PY'
import sys

def pdf_escape(s: str) -> str:
    return s.replace("\\", "\\\\").replace("(", "\\(").replace(")", "\\)")

pages_data = [
    {
        "title": True,
        "lines": [
            ("OF STUDIES", "B", 28, 300),
            ("& ON THE ART OF READING", "B", 13, 336),
            ("Francis Bacon  (1597)", "I", 12, 392),
            ("Public Domain Edition", "R", 10, 416),
        ],
    },
    {
        "title": False,
        "header": "OF STUDIES",
        "num": "2",
        "heading": "I. Of Studies",
        "paras": [
            [
                "Studies serve for delight, for ornament, and for",
                "ability. Their chief use for delight is in",
                "privateness and retiring; for ornament, is in",
                "discourse; and for ability, is in the judgment",
                "and disposition of business.",
            ],
            [
                "For expert men can execute, and perhaps judge of",
                "particulars, one by one; but the general counsels,",
                "and the plots and marshalling of affairs, come",
                "best from those that are learned.",
            ],
            [
                "To spend too much time in studies is sloth; to",
                "use them too much for ornament is affectation;",
                "to make judgment wholly by their rules is the",
                "humour of a scholar. They perfect nature, and",
                "are perfected by experience.",
            ],
            [
                "Read not to contradict and confute; nor to",
                "believe and take for granted; nor to find talk",
                "and discourse; but to weigh and consider.",
            ],
        ],
    },
    {
        "title": False,
        "header": "FRANCIS BACON",
        "num": "3",
        "heading": "II. On Weighing Books",
        "paras": [
            [
                "Some books are to be tasted, others to be",
                "swallowed, and some few to be chewed and",
                "digested; that is, some books are to be read",
                "only in parts; others to be read, but not",
                "curiously; and some few to be read wholly, and",
                "with diligence and attention.",
            ],
            [
                "Reading maketh a full man; conference a ready",
                "man; and writing an exact man. And therefore,",
                "if a man write little, he had need have a great",
                "memory; if he confer little, he had need have a",
                "present wit; and if he read little, he had need",
                "have much cunning.",
            ],
            [
                "Histories make men wise; poets witty; the",
                "mathematics subtle; natural philosophy deep;",
                "moral grave; logic and rhetoric able to contend.",
                "Abeunt studia in mores.",
            ],
        ],
    },
    {
        "title": False,
        "header": "OF READING",
        "num": "4",
        "heading": "III. On Quiet Attention",
        "paras": [
            [
                "A good book is the precious life-blood of a",
                "master spirit, embalmed and treasured up on",
                "purpose to a life beyond life. The quiet turn",
                "of a leaf slows thought until the sentence can",
                "settle cleanly in memory.",
            ],
            [
                "Crafty men contemn studies, simple men admire",
                "them, and wise men use them; for they teach not",
                "their own use, but that is a wisdom without them",
                "and above them, won by observation.",
            ],
            [
                "Margins belong to the reader. A light mark in",
                "ochre or sage gathers passages worth returning",
                "to in an evening study under a warm lamp.",
            ],
        ],
    },
    {
        "title": False,
        "header": "COLOPHON",
        "num": "5",
        "heading": "IV. Colophon",
        "paras": [
            [
                "Set locally in classic serif proportions as a",
                "public-domain specimen for Bifolia, a tactile",
                "3D PDF reader crafted in Rust with wgpu, egui,",
                "and PDFium.",
            ],
            [
                "No telemetry, no accounts, no network requests.",
                "Reading progress, bookmarks, and highlights",
                "remain strictly on disk inside your local",
                "SQLite library.",
            ],
        ],
    },
]

# Build PDF objects: 1=Catalog, 2=Pages, 3=Times-Roman, 4=Times-Bold, 5=Times-Italic, 6=Info
objects = []
def add_obj(body: bytes) -> int:
    objects.append(body)
    return len(objects)

add_obj(b"<< /Type /Catalog /Pages 2 0 R >>")
pages_placeholder_idx = add_obj(b"")
f_roman = add_obj(b"<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman >>")
f_bold = add_obj(b"<< /Type /Font /Subtype /Type1 /BaseFont /Times-Bold >>")
f_italic = add_obj(b"<< /Type /Font /Subtype /Type1 /BaseFont /Times-Italic >>")
info_obj = add_obj(b"<< /Title (Of Studies) /Author (Francis Bacon) >>")

W, H = 504, 684  # Classic 7 x 9.5 in book proportion
page_refs = []

for p in pages_data:
    cmds = []
    # Subtle off-white archival page ground
    cmds.append("0.985 0.968 0.935 rg 0 0 %d %d re f" % (W, H))
    cmds.append("0.06 0.05 0.045 rg")
    if p["title"]:
        # Ornamental double border
        cmds.append("0.55 0.45 0.32 RG 1.2 w 54 64 %d %d re S" % (W - 108, H - 128))
        cmds.append("0.55 0.45 0.32 RG 0.5 w 60 70 %d %d re S" % (W - 120, H - 140))
        # Subtle divider rule
        cmds.append("0.55 0.45 0.32 RG 0.7 w 164 318 m 340 318 l S")
        for text, font_k, size, top_y in p["lines"]:
            font_name = {"R": "F1", "B": "F2", "I": "F3"}[font_k]
            approx_w = len(text) * size * 0.52
            x = (W - approx_w) * 0.5
            y = H - top_y
            cmds.append(f"BT /{font_name} {size} Tf 1 0 0 1 {x:.1f} {y:.1f} Tm ({pdf_escape(text)}) Tj ET")
    else:
        # Running header + hairline rule + page number
        cmds.append("0.34 0.28 0.22 rg")
        cmds.append(f"BT /F3 10 Tf 1 0 0 1 60 {H - 54} Tm ({pdf_escape(p['header'])}) Tj ET")
        cmds.append(f"BT /F1 10.5 Tf 1 0 0 1 {W - 70} {H - 54} Tm ({pdf_escape(p['num'])}) Tj ET")
        cmds.append("0.62 0.54 0.44 RG 0.6 w 60 %d m %d %d l S" % (H - 64, W - 60, H - 64))
        cmds.append("0.06 0.05 0.045 rg")
        cmds.append(f"BT /F2 18 Tf 1 0 0 1 60 {H - 112} Tm ({pdf_escape(p['heading'])}) Tj ET")
        y = H - 152
        for para in p["paras"]:
            for line in para:
                cmds.append(f"BT /F1 14.5 Tf 1 0 0 1 60 {y:.1f} Tm ({pdf_escape(line)}) Tj ET")
                y -= 22.5
            y -= 14.0

    stream = "\n".join(cmds).encode("latin-1")
    content_obj = add_obj(
        f"<< /Length {len(stream)} >>\nstream\n".encode("ascii") + stream + b"\nendstream"
    )
    page_obj = add_obj(
        f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {W} {H}] "
        f"/Resources << /Font << /F1 {f_roman} 0 R /F2 {f_bold} 0 R /F3 {f_italic} 0 R >> >> "
        f"/Contents {content_obj} 0 R >>".encode("ascii")
    )
    page_refs.append(f"{page_obj} 0 R")

kids = " ".join(page_refs)
objects[pages_placeholder_idx - 1] = f"<< /Type /Pages /Kids [{kids}] /Count {len(page_refs)} >>".encode("ascii")

out = bytearray(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n")
offsets = [0]
for i, body in enumerate(objects, start=1):
    offsets.append(len(out))
    out.extend(f"{i} 0 obj\n".encode("ascii"))
    out.extend(body)
    out.extend(b"\nendobj\n")

xref_pos = len(out)
out.extend(f"xref\n0 {len(objects) + 1}\n0000000000 65535 f \n".encode("ascii"))
for off in offsets[1:]:
    out.extend(f"{off:010d} 00000 n \n".encode("ascii"))
out.extend(
    f"trailer\n<< /Size {len(objects) + 1} /Root 1 0 R /Info {info_obj} 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n".encode("ascii")
)
with open(sys.argv[1], "wb") as f:
    f.write(out)
print(f"Generated {len(page_refs)}-page specimen PDF: {sys.argv[1]} ({len(out)} bytes)")
PY
}

encode_gif() {
    local input_args=("$@")
    local width fps palette="${TMP_DIR}/palette.png" candidate="${TMP_DIR}/out.gif"

    for spec in "1280:15" "1280:12" "1152:15" "1080:15" "960:15" "860:15"; do
        width="${spec%%:*}"
        fps="${spec#*:}"
        echo "Encoding preview GIF (${width}px @ ${fps} fps)..."
        ffmpeg -y -v error "${input_args[@]}" \
            -vf "fps=${fps},scale='min(${width},iw)':-1:flags=lanczos,palettegen=max_colors=256:stats_mode=diff" \
            "${palette}"
        ffmpeg -y -v error "${input_args[@]}" -i "${palette}" \
            -lavfi "fps=${fps},scale='min(${width},iw)':-1:flags=lanczos [x]; [x][1:v] paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle" \
            -loop 0 "${candidate}"
        if command -v magick >/dev/null 2>&1; then
            magick "${candidate}" -fuzz 1.5% -layers OptimizeTransparency +remap "${TMP_DIR}/opt.gif" && mv "${TMP_DIR}/opt.gif" "${candidate}"
        elif command -v gifsicle >/dev/null 2>&1; then
            gifsicle -O3 --lossy=30 "${candidate}" -o "${TMP_DIR}/opt.gif" && mv "${TMP_DIR}/opt.gif" "${candidate}"
        fi
        local sz
        sz="$(wc -c < "${candidate}")"
        echo "  -> ${sz} bytes"
        if [[ "${sz}" -le "${MAX_BYTES}" ]]; then
            mv "${candidate}" "${OUT_GIF}"
            echo "Wrote ${OUT_GIF} (${sz} bytes, ${width}px @ ${fps} fps)"
            return 0
        fi
    done

    mv "${candidate}" "${OUT_GIF}"
    echo "Warning: ${OUT_GIF} still exceeds ${MAX_BYTES} bytes ($(wc -c < "${OUT_GIF}") bytes)" >&2
    return 1
}

if [[ -n "${FROM_VIDEO}" ]]; then
    test -f "${FROM_VIDEO}" || { echo "Video not found: ${FROM_VIDEO}" >&2; exit 1; }
    encode_gif -i "${FROM_VIDEO}"
else
    if [[ -z "${PDF_PATH}" ]]; then
        PDF_PATH="${TMP_DIR}/bifolia_specimen.pdf"
        generate_sample_pdf "${PDF_PATH}"
    fi
    test -f "${PDF_PATH}" || { echo "PDF not found: ${PDF_PATH}" >&2; exit 1; }

    if [[ -z "${PDFIUM_LIB_PATH:-}" && -f "${HOME}/.local/lib/bifolia/libpdfium.so" ]]; then
        export PDFIUM_LIB_PATH="${HOME}/.local/lib/bifolia/libpdfium.so"
    fi

    FRAMES_DIR="${TMP_DIR}/frames"
    mkdir -p "${FRAMES_DIR}"
    cargo run --release -p book-app --features demo-capture --manifest-path "${REPO_ROOT}/Cargo.toml" \
        -- --capture-demo "${FRAMES_DIR}" "${PDF_PATH}"

    encode_gif -framerate 18 -i "${FRAMES_DIR}/frame_%04d.png"
fi
