ARCH ?= x86_64
BUILD_DIR := build/$(ARCH)
LIBC_DIR ?= ../libc/build/$(ARCH)
CC ?= gcc
PROGRAMS := init shell cat ls stress ptrcheck mmapcheck faultcheck isocheck
INCLUDES := -I../libc/include
CFLAGS := -ffreestanding -fno-stack-protector -fno-builtin -nostdlib -nostartfiles -Wall -Wextra -Os $(INCLUDES)
LDFLAGS := -nostdlib -nostartfiles -static -no-pie -Wl,-T,../user.ld -Wl,--build-id=none
CRT0 := $(LIBC_DIR)/crt0.o
# Each program links into its own 2 MiB window: the kernel has one address space,
# so a child exec must never land on the image its parent is still running.
PROGRAM_BASE_init := 0x400000
PROGRAM_BASE_shell := 0x600000
PROGRAM_BASE_cat := 0x800000
PROGRAM_BASE_ls := 0xa00000
PROGRAM_BASE_stress := 0xc00000
PROGRAM_BASE_ptrcheck := 0xe00000
PROGRAM_BASE_mmapcheck := 0x1000000
PROGRAM_BASE_faultcheck := 0x1200000
PROGRAM_BASE_isocheck := 0x1400000
LIBKUSER := $(LIBC_DIR)/libkuser.a

ifeq ($(ARCH),x86_64)
CFLAGS += -m64 -fno-pic -fno-pie
else ifeq ($(ARCH),arm64)
CC ?= aarch64-linux-gnu-gcc
CFLAGS += -fno-pic -fno-pie
endif

.PHONY: all clean

all: $(addprefix $(BUILD_DIR)/,$(addsuffix .elf,$(PROGRAMS)))

$(BUILD_DIR):
	@mkdir -p $@

$(BUILD_DIR)/%.elf: src/%.c $(CRT0) $(LIBKUSER) ../user.ld | $(BUILD_DIR)
	$(CC) $(CFLAGS) $< $(CRT0) $(LIBKUSER) -Wl,--defsym=IMAGE_BASE=$(PROGRAM_BASE_$*) $(LDFLAGS) -o $@

clean:
	rm -rf build
