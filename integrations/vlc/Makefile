# Makefile for the Under Pressure (.upa) VLC 3.0.x demux plugin -> build/libupa_plugin.so
#
#   make                                  # build against the repo-root libunderpressure
#   make UPA_LIB=/path/libunderpressure.a UPA_INC=/path/include
#   make install                          # into `pkg-config --variable=pluginsdir vlc-plugin`/demux
#   make install-user                     # into ~/.local/lib/vlc/plugins (use VLC_PLUGIN_PATH)
#
ROOT      ?= $(abspath ../..)
UPA_INC   ?= $(ROOT)/include
UPA_LIB   ?= $(ROOT)/target/release/libunderpressure.a
UPA_EXT_INC ?= $(ROOT)/integrations/ffmpeg/include
# libunderpressure exports the v0.2 streaming ABI natively (upa_open_io / upa_decode_segment), so no
# bridge is linked by default.  Legacy only: building against an old v0.1 libunderpressure.a needs
# UPA_SHIM=$(ROOT)/integrations/ffmpeg/compat/upa_ext_shim.c (temp-WAV bridge, testing only).
UPA_SHIM  ?=

PKG_CONFIG ?= pkg-config
VLC_CFLAGS := $(shell $(PKG_CONFIG) --cflags vlc-plugin)
VLC_LIBS   := $(shell $(PKG_CONFIG) --libs vlc-plugin)
VLC_PLUGINDIR := $(shell $(PKG_CONFIG) --variable=pluginsdir vlc-plugin)
VLC_VERSION   := $(shell $(PKG_CONFIG) --modversion vlc-plugin)

CC      ?= cc
CFLAGS  ?= -O2 -g
WARN    := -Wall -Wextra
CPPFLAGS_ALL := -std=gnu11 -fPIC $(WARN) $(VLC_CFLAGS) -DMODULE_STRING=\"upa\" \
                -I$(UPA_INC) -I$(UPA_EXT_INC) $(if $(UPA_SHIM),-DUPA_EXT_SHIM)
LDFLAGS_ALL := -shared -Wl,--no-undefined -Wl,--gc-sections -Wl,--exclude-libs,ALL -Wl,-z,defs \
               -Wl,--version-script=src/libupa_plugin.map

B := build
PLUGIN := $(B)/libupa_plugin.so
OBJS := $(B)/upa.o $(if $(UPA_SHIM),$(B)/upa_ext_shim.o)

all: $(PLUGIN)

$(B):
	mkdir -p $(B)

$(B)/upa.o: src/upa.c | $(B)
	$(CC) $(CPPFLAGS_ALL) $(CFLAGS) -ffunction-sections -fdata-sections -c $< -o $@

$(B)/upa_ext_shim.o: $(UPA_SHIM) | $(B)
	$(CC) -std=gnu11 -fPIC $(WARN) $(CFLAGS) -ffunction-sections -fdata-sections -I$(UPA_INC) -I$(UPA_EXT_INC) -c $< -o $@

$(PLUGIN): $(OBJS) $(UPA_LIB) src/libupa_plugin.map
	$(CC) $(LDFLAGS_ALL) $(LDFLAGS) -o $@ $(OBJS) $(UPA_LIB) $(VLC_LIBS) -lpthread -ldl -lm
	@echo "built $@ for VLC $(VLC_VERSION)"

strip: $(PLUGIN)
	strip --strip-unneeded $(PLUGIN)

install: $(PLUGIN)
	install -D -m 0644 $(PLUGIN) $(DESTDIR)$(VLC_PLUGINDIR)/demux/libupa_plugin.so
	-$(VLC_PLUGINDIR)/../vlc-cache-gen $(VLC_PLUGINDIR) 2>/dev/null || true

install-user: $(PLUGIN)
	install -D -m 0644 $(PLUGIN) $(HOME)/.local/lib/vlc/plugins/demux/libupa_plugin.so
	@echo "run VLC with VLC_PLUGIN_PATH=$(HOME)/.local/lib/vlc/plugins"

uninstall:
	rm -f $(DESTDIR)$(VLC_PLUGINDIR)/demux/libupa_plugin.so

test: $(PLUGIN)
	./test/run_tests.sh

clean:
	rm -rf $(B)

.PHONY: all strip install install-user uninstall test clean
