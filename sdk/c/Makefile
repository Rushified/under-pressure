# Plain-make build of the C SDK examples (no CMake needed).
#   make            -> cargo-builds ../target/release/libunderpressure_sdk.a, then the examples into bin/
#   make UPA_SDK_LIB=/path/to/libunderpressure_sdk.a   (use a prebuilt library)
#   make test       -> runs the examples on the repo's sample .upa files and checks bit-exactness against `upa decode`
CC ?= cc
CFLAGS ?= -O2 -std=c11 -Wall -Wextra -Wpedantic
UPA_SDK_LIB ?= ../target/release/libunderpressure_sdk.a
SAMPLES ?= ../../docs/samples
UPA_CLI ?= ../../target/release/upa
LIBS = $(UPA_SDK_LIB) -lpthread -ldl -lm
EX = bin/decode_wav bin/selective_stream bin/inspect_spatial

all: $(EX)
../target/release/libunderpressure_sdk.a:
	cd .. && cargo build --release -p underpressure-sdk-c
bin/%: examples/%.c include/underpressure_sdk.h $(UPA_SDK_LIB)
	@mkdir -p bin
	$(CC) $(CFLAGS) -Iinclude $< -o $@ $(LIBS)
test: all
	SAMPLES=$(SAMPLES) UPA_CLI=$(UPA_CLI) ./run_tests.sh
clean:
	rm -rf bin
.PHONY: all test clean
