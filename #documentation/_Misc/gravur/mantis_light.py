"""Which characters of the mantis belong to the limbs behind its body.

The tables give the text of these limbs per line of mantis.txt, counted from 0.
"before|light" marks only the part after the bar; "before" tells the place.
"""

from pathlib import Path

MANTIS = Path(__file__).resolve().parents[3] / "programs" / "desktop" / "assets" / "mantis.txt"
LINES = MANTIS.read_text(encoding="ascii").splitlines()

REAR_ARM = {
    17: [".+*:."], 18: ["=####*."], 19: ["@@@@*|+#+ '=##*", "@@@*: |##:"], 20: ["+%@@@|#=", "|'*%", "|+#-"],
    21: ["|+#="], 22: [".+%+|:##+ =#="], 23: ["|'####+", "|=#"],
    24: ["|*#:", "'*#+"], 25: ["|*#:", "#-       |-"], 26: ["|=#-"], 27: ["|=*-"],
    28: ["|:*'"], 29: ["|.+"], 30: ["|.'"],
}
REAR_LEGS = {
    # The raised hind leg.
    21: [".-+#%*."], 22: [".-*@@%+: +%:"], 23: [".-+%@@#=.    :%:"],
    24: ["|.-+%@@%+:        :#:"], 25: ["+%@@@|@@@#+:            :#:"], 26: ["-:.|:#:"],
    # The two legs below the abdomen.
    33: ["|=#-"], 34: ["|*=", "|:#:"], 35: ["|:+", "|:#:"], 36: ["|*=", "|:#:"],
    37: ["|:+", "|:#:"], 38: ["|*=", "|:*-"], 39: ["|:+.", "|.*=."], 40: ["|`=--..", "|:*-"],
    41: ["|`=+-._"], 42: ["|`--:."]}
# The claw of the rear arm: the leftmost match counts, for all others the rightmost.
CLAW = {"*#:", "=#-", "=*-", ":*'", ".+", ".'"}


def find(row, part, claw):
    before, _, light = part.rpartition("|")
    line, text = LINES[row], before + light
    if text not in line:
        raise ValueError(f"line {row} of mantis.txt has no {text!r}")
    start = (line.find(text) if claw else line.rfind(text)) + len(before)
    return [(column, row) for column in range(start, start + len(light)) if line[column] != " "]


LIGHT = {place for table in (REAR_ARM, REAR_LEGS) for row, parts in table.items() for part in parts
         for place in find(row, part, table is REAR_ARM and part.rpartition("|")[2] in CLAW)}
