from math import sin, cos, pi

for i, (name, light, base, dark, mark) in enumerate(
    [
        (
            "received",
            "92e3ed",
            "196789",
            "103351",
            "M30 36H90V72H30ZM30 36L60 58L90 36M30 72L49 51M90 72L71 51",
        ),
        (
            "working",
            "ffbc62",
            "b44412",
            "67230a",
            "M24 41H43V34H92V47L76 52Q64 63 83 74H40Q58 58 44 53Q30 51 24 41Z",
        ),
        (
            "checking",
            "d4afff",
            "694393",
            "31144f",
            "M70 52A18 18 0 1 1 34 52A18 18 0 1 1 70 52M66 66L85 83M43 50Q44 44 51 43",
        ),
        (
            "almost-ready",
            "96edb5",
            "15745f",
            "074435",
            "M28 54L89 32L70 78L58 63L46 73V60ZM46 60L89 32L58 63",
        ),
        (
            "ready",
            "ff8264",
            "bb1b29",
            "650c1b",
            "M32 41L47 51L60 32L73 51L88 41L81 66H39ZM41 74H79",
        ),
    ]
):

    def ring(r, n):
        return " ".join(
            f"{60 + cos(j * pi / n) * r(j):.1f},{54 + sin(j * pi / n) * r(j):.1f}"
            for j in range(n * 2)
        )

    wax = ring(lambda j: 49 + 2 * sin(j * 1.2 + i) + 1.4 * cos(j * 0.5), 60)
    ribbons = (
        '<path d="M31 74L13 116L33 108L44 119L58 87M89 74L107 116L87 108L76 119L62 87" fill="url(#wax)" stroke="#'
        + dark
        + '" stroke-width="3"/>'
        if i >= 3
        else ""
    )
    open(
        "assets/" + name + ".svg", "w"
    ).write(f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 122">
<defs>
<linearGradient id="wax" x2=".35" y2="1"><stop stop-color="#{light}"/><stop offset=".37" stop-color="#{base}"/><stop offset=".85" stop-color="#{dark}"/><stop offset="1" stop-color="#{base}"/></linearGradient>
<linearGradient id="gold" x2=".2" y2="1"><stop stop-color="#fff9bf"/><stop offset=".45" stop-color="#eda743"/><stop offset=".68" stop-color="#fff9b6"/><stop offset="1" stop-color="#c58228"/></linearGradient>
<path id="crest" d="{mark}"/></defs>
{ribbons}
<polygon points="{wax}" fill="url(#wax)" stroke="#{dark}" stroke-width="2"/>
<circle cx="60" cy="54" r="42" fill="#{dark}" stroke="#{light}" stroke-width="2"/>
<circle cx="60" cy="55" r="38" fill="url(#wax)" stroke="url(#gold)" stroke-width="3"/>
<circle cx="60" cy="55" r="34" fill="none" stroke="#ffdf91" stroke-dasharray="1 5" stroke-width="2"/>
<g stroke-linejoin="round" stroke-linecap="round" fill="{"url(#gold)" if i in (1, 4) else "none"}">
<use href="#crest" stroke="#{dark}" stroke-width="8" y="2"/>
<use href="#crest" stroke="url(#gold)" stroke-width="5"/>
</g></svg>''')
    open(
        "assets/" + name + "-outline.svg", "w"
    ).write(f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 122" stroke="#906c3c" stroke-width="3" fill="#fff4d9">
 <polygon points="{wax}"/><circle cx="60" cy="54" r="42" stroke-dasharray="4 4"/>
 <path d="{mark}" fill="none" stroke-width="5" stroke-linejoin="round"/>
 </svg>''')
