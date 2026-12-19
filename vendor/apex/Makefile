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
CXX = clang++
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
HELLO_ELF := $(BUILD)/$(ARCH)/hello.elf
C_SMOKE_ELF := $(BUILD)/$(ARCH)/apex_c_smoke.elf
CPP_SMOKE_ELF := $(BUILD)/$(ARCH)/apex_cpp_smoke.elf
C23_SMOKE_ELF := $(BUILD)/$(ARCH)/apex_c23_smoke.elf
CRT_OBJ := $(OBJDIR)/runtime/crt0_$(ARCH).o
STUBS_OBJ := $(OBJDIR)/arch/$(ARCH)/syscall_stubs.o
LDSCRIPT := ld/$(ARCH)-r9-user.ld

# The upstream C set, minus the Plan 9 compiler's per-arch assembly and the
# host facilities r9's runtime supplies (fd table, exit, abort, ioctl, heap).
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
	-not -path 'src/ap/gen/calloc.c' \
	-not -path 'src/ap/plan9/_envsetup.c' \
	-not -path 'src/ap/plan9/_fdinfo.c' \
	-not -path 'src/ap/plan9/_exit.c' \
	-not -path 'src/ap/plan9/malloc.c' \
	| sort)
RUNTIME_SRCS := runtime/apex_r9_runtime.c runtime/apex_r9_alloc.c runtime/apex_r9_stat.c \
	runtime/apex_r9_posix.c runtime/apex_r9_strtod.c runtime/apex_r9_c23.c
CXX_SRCS := runtime/apex_cxx.cpp
ifeq ($(ARCH),aarch64)
SETJMP_SRC := runtime/setjmp_aarch64.S
QUAD_SRCS := $(sort $(wildcard runtime/compiler_rt/*.c))
else
QUAD_SRCS :=
SETJMP_SRC := runtime/setjmp_x86_64.S
endif
HELLO_SRC := tests/hello.c
C_SMOKE_SRC := tests/apex_c_smoke.c
CPP_SMOKE_SRC := tests/apex_cpp_smoke.cpp
C23_SMOKE_SRC := tests/apex_c23_smoke.c
C23_SMOKE_EMBED := tests/apex_c23_embed.txt

APEX_OBJS := $(patsubst %.c,$(OBJDIR)/%.o,$(APEX_SRCS))
RUNTIME_OBJS := $(patsubst %.c,$(OBJDIR)/%.o,$(RUNTIME_SRCS))
CXX_OBJS := $(patsubst %.cpp,$(OBJDIR)/%.o,$(CXX_SRCS))
QUAD_OBJS := $(patsubst %.c,$(OBJDIR)/%.o,$(QUAD_SRCS))
SETJMP_OBJ := $(OBJDIR)/$(SETJMP_SRC:.S=.o)
LOCAL_OBJS := $(CRT_OBJ) $(STUBS_OBJ) $(SETJMP_OBJ)
HELLO_OBJ := $(OBJDIR)/$(HELLO_SRC:.c=.o)
C_SMOKE_OBJ := $(OBJDIR)/$(C_SMOKE_SRC:.c=.o)
CPP_SMOKE_OBJ := $(OBJDIR)/$(CPP_SMOKE_SRC:.cpp=.o)
C23_SMOKE_OBJ := $(OBJDIR)/$(C23_SMOKE_SRC:.c=.o)
ALL_OBJS := $(APEX_OBJS) $(RUNTIME_OBJS) $(CXX_OBJS) $(QUAD_OBJS) $(LOCAL_OBJS)

CPPFLAGS := -D_PLAN9_SOURCE -D_POSIX_SOURCE -D_SUSV2_SOURCE -D_BSD_EXTENSION \
	-DPATH_MAX=4096 \
	-Iinclude -I$(ARCH_INCLUDE) -Isrc/ap/internal -Iruntime/compiler_rt
BASE_CFLAGS := --target=$(TRIPLE) -O2 -ffreestanding -fno-builtin \
	-fno-stack-protector -fno-pic -fno-pie -fno-ident \
	-fno-asynchronous-unwind-tables -fno-unwind-tables \
	-nostdinc -Wno-everything $(ARCH_CFLAGS) $(CPPFLAGS)
CFLAGS := $(BASE_CFLAGS) -std=gnu11
C23_CFLAGS := $(BASE_CFLAGS) -std=c23 -Werror=strict-prototypes
# APEX's stddef.h typedefs wchar_t, which C++ has as a builtin type.
CXXFLAGS := $(BASE_CFLAGS) -std=gnu++17 -fno-exceptions -fno-rtti \
	-fno-threadsafe-statics -nostdinc++ -D_WCHAR_T
ASFLAGS := --target=$(TRIPLE) -nostdinc -Wno-everything
LDFLAGS := -m $(LD_EMU) -static -no-pie --build-id=none \
	-z max-page-size=4096 -z noexecstack -T $(LDSCRIPT)

.PHONY: all x86_64 aarch64 build-one check clean print-config

all: x86_64 aarch64

x86_64:
	$(MAKE) ARCH=x86_64 build-one
aarch64:
	$(MAKE) ARCH=aarch64 build-one

build-one: $(LIB) $(HELLO_ELF) $(C_SMOKE_ELF) $(CPP_SMOKE_ELF) $(C23_SMOKE_ELF)
	@printf 'built %s, %s, %s, %s and %s\n' '$(LIB)' '$(HELLO_ELF)' \
		'$(C_SMOKE_ELF)' '$(CPP_SMOKE_ELF)' '$(C23_SMOKE_ELF)'

$(LIB): $(ALL_OBJS)
	@mkdir -p $(dir $@)
	# ar rcsD replaces members but never removes a stale one; a shrinking
	# source set would otherwise leave an old object in the archive.
	rm -f $@
	$(AR) rcsD $@ $^

$(HELLO_ELF): $(CRT_OBJ) $(HELLO_OBJ) $(LIB) $(LDSCRIPT)
	@mkdir -p $(dir $@)
	$(LD) $(LDFLAGS) -o $@ $(CRT_OBJ) $(HELLO_OBJ) $(LIB)
	@$(READELF) -h -l $@ >/dev/null

$(C_SMOKE_ELF): $(CRT_OBJ) $(C_SMOKE_OBJ) $(LIB) $(LDSCRIPT)
	@mkdir -p $(dir $@)
	$(LD) $(LDFLAGS) -o $@ $(CRT_OBJ) $(C_SMOKE_OBJ) $(LIB)

$(CPP_SMOKE_ELF): $(CRT_OBJ) $(CPP_SMOKE_OBJ) $(LIB) $(LDSCRIPT)
	@mkdir -p $(dir $@)
	$(LD) $(LDFLAGS) -o $@ $(CRT_OBJ) $(CPP_SMOKE_OBJ) $(LIB)

$(C23_SMOKE_ELF): $(CRT_OBJ) $(C23_SMOKE_OBJ) $(LIB) $(LDSCRIPT)
	@mkdir -p $(dir $@)
	$(LD) $(LDFLAGS) -o $@ $(CRT_OBJ) $(C23_SMOKE_OBJ) $(LIB)

$(C23_SMOKE_OBJ): $(C23_SMOKE_SRC) $(C23_SMOKE_EMBED)
	@mkdir -p $(dir $@)
	$(CC) $(C23_CFLAGS) -c $< -o $@

$(OBJDIR)/%.o: %.c
	@mkdir -p $(dir $@)
	$(CC) $(CFLAGS) -c $< -o $@

$(OBJDIR)/%.o: %.cpp
	@mkdir -p $(dir $@)
	$(CXX) $(CXXFLAGS) -c $< -o $@

$(OBJDIR)/%.o: %.S
	@mkdir -p $(dir $@)
	$(CC) $(ASFLAGS) -c $< -o $@

check: all
	sh tests/check_symbols.sh x86_64 $(BUILD)/x86_64/libapex.a
	sh tests/check_symbols.sh aarch64 $(BUILD)/aarch64/libapex.a
	sh tests/check_elf.sh x86_64 $(BUILD)/x86_64/hello.elf
	sh tests/check_elf.sh aarch64 $(BUILD)/aarch64/hello.elf
	sh tests/check_elf.sh x86_64 $(BUILD)/x86_64/apex_c_smoke.elf
	sh tests/check_elf.sh aarch64 $(BUILD)/aarch64/apex_c_smoke.elf
	sh tests/check_elf.sh x86_64 $(BUILD)/x86_64/apex_cpp_smoke.elf
	sh tests/check_elf.sh aarch64 $(BUILD)/aarch64/apex_cpp_smoke.elf
	sh tests/check_elf.sh x86_64 $(BUILD)/x86_64/apex_c23_smoke.elf
	sh tests/check_elf.sh aarch64 $(BUILD)/aarch64/apex_c23_smoke.elf

print-config:
	@printf 'ARCH=%s\nTRIPLE=%s\nLIB=%s\nELF=%s\nC_SMOKE=%s\nCPP_SMOKE=%s\nC23_SMOKE=%s\n' \
		'$(ARCH)' '$(TRIPLE)' '$(LIB)' '$(HELLO_ELF)' '$(C_SMOKE_ELF)' \
		'$(CPP_SMOKE_ELF)' '$(C23_SMOKE_ELF)'

clean:
	rm -rf $(BUILD)
