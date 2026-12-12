# Standalone APEX cross-build for r9.
#
#   make x86_64
#   make aarch64
#   make check
#
# The compiler is Clang targeting *-unknown-none-elf; the linker is
# ld.lld, driven by r9's one-load-per-permission layout.  Nothing here
# touches the r9 kernel crates or the root flake.

CC = clang
LD = ld.lld
AR = llvm-ar
READELF = llvm-readelf

BUILD ?= build
ARCH ?= x86_64

VALID_ARCHS := x86_64 aarch64
ifeq ($(filter $(ARCH),$(VALID_ARCHS)),)
$(error ARCH must be one of $(VALID_ARCHS), not '$(ARCH)')
endif

ifeq ($(ARCH),x86_64)
TRIPLE := x86_64-unknown-none-elf
ARCH_INCLUDE := amd64/include
LD_EMU := elf_x86_64
ARCH_CFLAGS := -mno-red-zone
else
TRIPLE := aarch64-unknown-none-elf
ARCH_INCLUDE := arch/aarch64/include
LD_EMU := aarch64elf
ARCH_CFLAGS :=
endif

OBJDIR := $(BUILD)/$(ARCH)/obj
LIB := $(BUILD)/$(ARCH)/libapex.a
ELF := $(BUILD)/$(ARCH)/hello.elf
CRT_SRC := runtime/crt0_$(ARCH).S
STUBS_SRC := arch/$(ARCH)/syscall_stubs.S
LDSCRIPT := ld/$(ARCH)-r9-user.ld

# The upstream C set, minus the Plan 9 compiler's per-arch assembly and the
# host facilities r9's runtime supplies (fd table, exit, abort, ioctl).
APEX_SRCS := $(shell find src/ap -name '*.c' \
	-not -path 'src/ap/386/*' \
	-not -path 'src/ap/amd64/*' \
	-not -path 'src/ap/arm/*' \
	-not -path 'src/ap/mips/*' \
	-not -path 'src/ap/power/*' \
	-not -path 'src/ap/sparc/*' \
	-not -path 'src/ap/crt/*' \
	-not -path 'src/ap/bsd/ioctl.c' \
	-not -path 'src/ap/gen/abort.c' \
	-not -path 'src/ap/plan9/_envsetup.c' \
	-not -path 'src/ap/plan9/_fdinfo.c' \
	-not -path 'src/ap/plan9/_exit.c' \
	| sort)
RUNTIME_SRCS := runtime/apex_r9_runtime.c
HELLO_SRC := tests/hello.c

APEX_OBJS := $(patsubst %.c,$(OBJDIR)/%.o,$(APEX_SRCS))
RUNTIME_OBJS := $(patsubst %.c,$(OBJDIR)/%.o,$(RUNTIME_SRCS))
LOCAL_OBJS := $(OBJDIR)/$(CRT_SRC:.S=.o) $(OBJDIR)/$(STUBS_SRC:.S=.o)
HELLO_OBJ := $(OBJDIR)/$(HELLO_SRC:.c=.o)
ALL_OBJS := $(APEX_OBJS) $(RUNTIME_OBJS) $(LOCAL_OBJS)

CPPFLAGS := -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION \
	-DPATH_MAX=4096 \
	-Iinclude -I$(ARCH_INCLUDE) -Isrc/ap/internal
CFLAGS := --target=$(TRIPLE) -std=gnu11 -O2 -ffreestanding -fno-builtin \
	-fno-stack-protector -fno-pic -fno-pie -fno-ident \
	-fno-asynchronous-unwind-tables -fno-unwind-tables \
	-nostdinc -Wno-everything $(ARCH_CFLAGS) $(CPPFLAGS)
ASFLAGS := --target=$(TRIPLE) -nostdinc -Wno-everything
LDFLAGS := -m $(LD_EMU) -static -no-pie --build-id=none \
	-z max-page-size=4096 -z noexecstack -T $(LDSCRIPT)

.PHONY: all x86_64 aarch64 check clean print-config

all: x86_64 aarch64

x86_64:
	$(MAKE) ARCH=x86_64 build-one
aarch64:
	$(MAKE) ARCH=aarch64 build-one

build-one: $(LIB) $(ELF)
	@printf 'built %s and %s\n' '$(LIB)' '$(ELF)'

$(LIB): $(ALL_OBJS)
	@mkdir -p $(dir $@)
	$(AR) rcsD $@ $^

$(ELF): $(CRT_SRC) $(HELLO_SRC) $(LIB) $(LDSCRIPT)
	@mkdir -p $(dir $@) $(dir $(HELLO_OBJ))
	$(CC) $(ASFLAGS) -c $(CRT_SRC) -o $(OBJDIR)/$(CRT_SRC:.S=.o)
	$(CC) $(CFLAGS) -c $(HELLO_SRC) -o $(HELLO_OBJ)
	$(LD) $(LDFLAGS) -o $@ $(OBJDIR)/$(CRT_SRC:.S=.o) $(HELLO_OBJ) $(LIB)
	$(READELF) -h -l $@

$(OBJDIR)/%.o: %.c
	@mkdir -p $(dir $@)
	$(CC) $(CFLAGS) -c $< -o $@

$(OBJDIR)/%.o: %.S
	@mkdir -p $(dir $@)
	$(CC) $(ASFLAGS) -c $< -o $@

check: all
	sh tests/check_elf.sh x86_64 $(BUILD)/x86_64/hello.elf
	sh tests/check_elf.sh aarch64 $(BUILD)/aarch64/hello.elf

print-config:
	@printf 'ARCH=%s\nTRIPLE=%s\nLIB=%s\nELF=%s\n' '$(ARCH)' '$(TRIPLE)' '$(LIB)' '$(ELF)'

clean:
	rm -rf $(BUILD)
