// DRAGON BALL FighterZ (0100A250097F0000, main 1.33) at the picture's shape: only the gate's registration is C, its handler is the crate's (src/aspect.rs)
#include "dbfz.h"

void dbfz_res_gate(uint64_t *regs, int param);
int dbfz_aspect_attach(void) { return dbfz_host->gate("OBS_DBFZ_RES", OBS_DBFZ_RES, dbfz_res_gate); }   // mod_dbfz.c's init
