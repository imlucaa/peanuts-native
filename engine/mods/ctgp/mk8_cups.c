// Registers src/cups.rs's gate and host hooks. check_no_hotpath_env.py keeps this file by name.
#include "ctgp.h"

void mk8_cups_gate(uint64_t *regs, int param);
const char *mk8_cups_rom_redirect(const char *rest);
void mk8_cups_save_commit_extra(const char *name, const char *work_dir);
int mk8_cups_save_hidden(const char *file);

void mk8_cups_attach(void) {
    static const dm_mod_hooks_t hooks = {
        .rom_redirect = mk8_cups_rom_redirect,
        .save_commit_extra = mk8_cups_save_commit_extra,
        .save_hidden = mk8_cups_save_hidden,
    };
    ctgp_host->gate("OBS_MK8_CUPS", OBS_MK8_CUPS, mk8_cups_gate);
    ctgp_host->hooks(&hooks);
}
