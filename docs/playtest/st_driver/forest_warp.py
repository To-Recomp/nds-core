# Spirit Tracks: warp into the Forest Temple (d_forest) from Link's house (needs `snap house` from replay_house.py).
# The house exit door actor embeds its destination record {course u32, ..., map u8 @+0xa}; two live copies exist in the
# actor lists (0x2366480 / 0x2392060 in USA 1.0 after replay_house.py). Overwrite the course index (d_forest = 25) and walk
# out the door (hold touch (128,185) ~260 frames): the game's own loader brings up Forest Temple floor 2.
import sys; sys.path.insert(0, "/tmp/st2")
from lib import *
c("restore house")
for a in (0x2366480, 0x2392060):
    c(f"poke {a:#x} 25 4")
run(700, 0, (128, 185))
shot("/tmp/st2/forest.png")
c("snap temple")
