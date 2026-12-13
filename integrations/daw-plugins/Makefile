# Linux / macOS build of the shared engine + UnderPressurePlayer.clap + the CLAP host harness (no CMake needed).
#   make                 -> build/UnderPressurePlayer.clap, build/clap_host_test
#   make test            -> run the host harness on the repo samples
#   make install-user    -> copy the .clap to ~/.clap
# UPA_SDK_LIB defaults to the SDK's cargo output; pass a prebuilt one with UPA_SDK_LIB=/path/libunderpressure_sdk.a
CC ?= cc
SDK ?= ../../sdk
UPA_SDK_LIB ?= $(SDK)/target/release/libunderpressure_sdk.a
SAMPLES ?= ../../docs/samples
CFLAGS ?= -O2
WARN = -std=c11 -Wall -Wextra -Wpedantic
INC = -Icore -Iclap -Iclap/third_party/clap/include -I$(SDK)/c/include
OUT = build
UNAME_S := $(shell uname -s)
ifeq ($(UNAME_S),Darwin)
# Apple ld: no --whole-archive / --exclude-libs / -z defs. force_load pulls the whole SDK archive, and exporting only
# clap_entry keeps the Rust symbols private. The host harness is a plain executable (no -rdynamic needed on macOS).
PLUGIN_LINK = -dynamiclib -Wl,-exported_symbol,_clap_entry -Wl,-force_load,$(UPA_SDK_LIB) -lpthread -ldl -lm
HOST_EXPORT =
else
PLUGIN_LINK = -shared -Wl,--whole-archive -Wl,--exclude-libs,ALL $(UPA_SDK_LIB) -Wl,--no-whole-archive -Wl,-z,defs -lpthread -ldl -lm
HOST_EXPORT = -rdynamic
endif

all: $(OUT)/UnderPressurePlayer.clap $(OUT)/clap_host_test
$(SDK)/target/release/libunderpressure_sdk.a:
	cd $(SDK) && cargo build --release -p underpressure-sdk-c
$(OUT)/UnderPressurePlayer.clap: clap/upa_clap_plugin.c clap/upa_clap_ext.h core/upa_daw_engine.c core/upa_daw_engine.h $(UPA_SDK_LIB)
	@mkdir -p $(OUT)
	$(CC) $(CFLAGS) $(WARN) $(INC) -fPIC -fvisibility=hidden -o $@ clap/upa_clap_plugin.c core/upa_daw_engine.c \
	  $(PLUGIN_LINK)
$(OUT)/clap_host_test: clap/test/clap_host_test.c $(UPA_SDK_LIB)
	@mkdir -p $(OUT)
	$(CC) $(CFLAGS) $(WARN) $(INC) $(HOST_EXPORT) -o $@ clap/test/clap_host_test.c $(UPA_SDK_LIB) -lpthread -ldl -lm
test: all
	$(OUT)/clap_host_test $(OUT)/UnderPressurePlayer.clap $(SAMPLES)/spatial_orbit_demo.upa $(SAMPLES)/wtc_studio_11ch_24_96.upa
install-user: $(OUT)/UnderPressurePlayer.clap
	mkdir -p $(HOME)/.clap && cp $< $(HOME)/.clap/
clean:
	rm -rf $(OUT)
.PHONY: all test install-user clean
