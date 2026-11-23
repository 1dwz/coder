import io

esc = "\x1b"
backslash = chr(92)
bel = "\x07"

lines = [
    "A" + esc + "]8;;https://example.com/x" + esc + backslash + "LINK" + esc + "]8;;" + esc + backslash + "B",
    "C" + esc + "]0;TITLE" + bel + "D",
    esc + "[31mRED" + esc + "[0m E",
]
io.open(".tmp/osc-probe.txt", "w", encoding="utf-8", newline="").write("\n".join(lines) + "\n")
print("wrote .tmp/osc-probe.txt")
