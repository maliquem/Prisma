# Gera as propostas de logo do Prisma (SVG) e a prévia. Rodar: python docs/logo/gerar.py
# O nome é desenhado à mão em traços (sem fonte), na grade de altura 100; o símbolo na grade 64 (4 = 1 px a 16 px).
from pathlib import Path

OUT = Path(__file__).parent

# Cores do tema (src/ui/gfx.rs): ACCENT, WARN, REC, TEXT, BG, SIDE. No fundo claro o azul escurece para ter contraste.
DARK = dict(ink="#e8eaee", acc="#7cc4ff", hi="#a9d9ff", lo="#3f86c4", warm="#ffb26b", red="#ff5a52", beam="#ffffff")
LIGHT = dict(ink="#17191d", acc="#2b8ee0", hi="#5aaef0", lo="#1a5c96", warm="#f08a2c", red="#e5483f", beam="#8a909c")
TILE = "#1b1d22"

S = 14  # espessura do traço das letras
# (avanço, traços); traços com ponta reta, cortados na faixa 0..100 pelo clipPath.
GLYPHS = [
    (67, ["M7,108 V7 H34 A25.5 25.5 0 0 1 34,58 H7"]),                      # P
    (67, ["M7,108 V7 H34 A25.5 25.5 0 0 1 34,58 H7", "M30,58 L64,108"]),     # R
    (14, ["M7,0 V100"]),                                                     # I
    (64, ["M64,7 H28.5 A21.5 21.5 0 0 0 28.5,50 H35.5 A21.5 21.5 0 0 1 35.5,93 H0"]),  # S
    (86, ["M7,108 V0 L43,72 L79,0 V108"]),                                   # M
    (76, ["M-2,112 L38,4 L78,112"]),                                         # A sem barra (Λ), eco do prisma
]
GAP = 20
KERN = [-3, -3, -3, 2, 2, 0]  # ajuste depois de cada letra


def wordmark(ink):
    x, out = 0, []
    for (adv, paths), kern in zip(GLYPHS, KERN):
        for d in paths:
            out.append(f'<path transform="translate({x} 0)" d="{d}"/>')
        x += adv + GAP + kern
    width = x - GAP
    body = "".join(out)
    return width, (f'<g fill="none" stroke="{ink}" stroke-width="{S}" stroke-linejoin="miter" '
                   f'stroke-miterlimit="6" clip-path="url(#cap)">{body}</g>')


def sym_feixe(c):
    # Prisma em contorno (herda o ícone atual): a luz entra pela face esquerda, atravessa e sai em leque
    # com três cores do tema. Tudo cabe em x 4..60 para ficar centrado na placa.
    # Dentro do prisma o raio é fino e meio apagado, para o triângulo não virar um A com barra.
    return (f'<path d="M5,34 L19,30" stroke="{c["beam"]}" stroke-width="5" stroke-linecap="round" fill="none"/>'
            f'<path d="M19,30 L38,30" stroke="{c["beam"]}" stroke-width="2" stroke-opacity="0.45" fill="none"/>'
            f'<path d="M38,30 L60,16 L60,27 Z" fill="{c["acc"]}"/>'
            f'<path d="M38,30 L60,27 L60,38 Z" fill="{c["warm"]}"/>'
            f'<path d="M38,30 L60,38 L60,49 Z" fill="{c["red"]}"/>'
            f'<path d="M29,10 L49,50 H9 Z" fill="none" stroke="{c["acc"]}" stroke-width="6" stroke-linejoin="round"/>')


def sym_facetas(c):
    # Prisma visto de cima: três faces de um tetraedro, em três tons de azul.
    return (f'<path d="M32,6 L32,40 L6,56 Z" fill="{c["hi"]}"/>'
            f'<path d="M32,6 L58,56 L32,40 Z" fill="{c["acc"]}"/>'
            f'<path d="M6,56 L32,40 L58,56 Z" fill="{c["lo"]}"/>')


def sym_monograma(c):
    # P de haste e bojo triangular: o bojo é o prisma, com uma faixa de luz.
    return (f'<rect x="10" y="6" width="12" height="52" rx="2" fill="{c["ink"]}"/>'
            f'<path d="M22,6 L56,24 L22,42 Z" fill="{c["acc"]}"/>'
            f'<path d="M22,24 L56,24 L39,33 L22,33 Z" fill="{c["warm"]}"/>')


DIRS = {"a-feixe": sym_feixe, "b-facetas": sym_facetas, "c-monograma": sym_monograma}


def svg(w, h, body, title):
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}">'
            f'<title>{title}</title>{body}</svg>\n')


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def build(name, sym):
    d = OUT / name
    for suffix, c in (("", DARK), ("-on-light", LIGHT)):
        write(d / f"logo-icon{suffix}.svg", svg(64, 64, sym(c), "Prisma"))
        ww, wm = wordmark(c["ink"])
        k = 0.56  # altura das letras = 56 de 128
        body = (f'<defs><clipPath id="cap"><rect x="-20" y="0" width="{ww + 40}" height="100"/></clipPath></defs>'
                f'<g transform="scale(2)">{sym(c)}</g>'
                f'<g transform="translate(156 36) scale({k})">{wm}</g>')
        write(d / f"logo{suffix}.svg", svg(round(156 + ww * k), 128, body, "Prisma"))
    # Placa do ícone do app (como o .ico atual): símbolo do fundo escuro sobre o cinza da barra lateral.
    write(d / "logo-tile.svg", svg(64, 64, f'<rect width="64" height="64" rx="14" fill="{TILE}"/>'
                                          f'<g transform="translate(8 8) scale(0.75)">{sym(DARK)}</g>', "Prisma"))


def preview():
    sizes = [16, 32, 64, 256]
    rows = []
    for name in DIRS:
        title = name.split("-", 1)[1].capitalize()
        cells = lambda f, bg: "".join(f'<img src="{name}/{f}" width="{s}" height="{s}">' for s in sizes)
        rows.append(f"""<section><h2>{name[0].upper()} · {title}</h2>
<div class="pair"><div class="dark">{cells("logo-icon.svg", 0)}</div><div class="light">{cells("logo-icon-on-light.svg", 0)}</div></div>
<div class="pair"><div class="bar"><span>ícone do app</span>{cells("logo-tile.svg", 0)}</div><div class="light"><span>ícone do app</span>{cells("logo-tile.svg", 0)}</div></div>
<div class="pair"><div class="dark"><img src="{name}/logo.svg" height="32"><img src="{name}/logo.svg" height="64"></div>
<div class="light"><img src="{name}/logo-on-light.svg" height="32"><img src="{name}/logo-on-light.svg" height="64"></div></div>
</section>""")
    write(OUT / "previa.html", f"""<!doctype html><meta charset="utf-8"><title>Prisma · propostas de logo</title>
<style>body{{margin:0;padding:24px;background:#24272e;color:#e8eaee;font:14px system-ui}}h1{{font-size:20px}}h2{{font-size:16px;margin:28px 0 8px}}
.pair{{display:grid;grid-template-columns:1fr 1fr;gap:12px;margin-bottom:12px}}
.pair>div{{display:flex;align-items:flex-end;gap:24px;padding:20px;border-radius:10px;flex-wrap:wrap}}
.dark{{background:#17191d}}.light{{background:#ffffff;color:#17191d}}.bar{{background:#202020}}span{{width:100%;font-size:12px;opacity:.6}}</style>
<h1>Prisma · três direções de logo</h1><p>Cada direção: símbolo a 16, 32, 64 e 256 px no fundo escuro e no claro; o ícone do app (placa escura como o atual) na barra de tarefas e em fundo claro; o logo com o nome em duas alturas.</p>
{"".join(rows)}
""")


for n, f in DIRS.items():
    build(n, f)
preview()
# Escolhida em 2026-11-28: B · Facetas. Vai para res/, de onde sai o prisma.ico (placa).
for f in (OUT / "b-facetas").glob("*.svg"):
    write(OUT.parent.parent / "res" / f.name, f.read_text(encoding="utf-8"))
