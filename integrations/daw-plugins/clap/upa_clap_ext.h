/* Custom CLAP extension of UnderPressurePlayer: load a .upa by path (main thread). */
#ifndef UPA_CLAP_EXT_H
#define UPA_CLAP_EXT_H
#include <clap/plugin.h>
#define UPA_CLAP_EXT_FILE "com.underpressure.player.file/1"
typedef struct upa_clap_plugin_file {
    bool (*load)(const clap_plugin_t *plugin, const char *path);   /* [main-thread] */
    const char *(*path)(const clap_plugin_t *plugin);              /* [main-thread] NULL if none */
    const char *(*last_error)(const clap_plugin_t *plugin);        /* [main-thread] */
} upa_clap_plugin_file_t;
#endif
