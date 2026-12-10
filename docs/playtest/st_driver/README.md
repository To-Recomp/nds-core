Driver for Spirit Tracks playtests (not part of the build):
- `python3 srv.py SAVE.sav` starts nds-run in NDS_INTERACTIVE mode behind /tmp/st2/sock (edit the nds-run path/ROM inside).
- `lib.py` client helpers (`c(cmd)`, `run`, `tap`, `mash`, `shot`, `montage`); `replay_house.py` replays boot -> Link's house (~130 s) and takes `snap house`.
- `forest_warp.py` warps from the house exit into d_forest (Forest Temple).
Needs a save with file 2 "NDS" created (docs/playtest/st_1_create_file.txt) copied to /tmp/st2/a.sav.
