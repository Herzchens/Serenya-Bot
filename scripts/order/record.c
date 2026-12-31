// Records which functions of a program run, in the order of their first call:
//
//   cc -O2 -shared -fPIC -o record.so record.c
//   LD_PRELOAD=./record.so RECORD=/tmp/run target/release/serenya run
//
// writes /tmp/run.<pid>, one symbol a line. SIGUSR2 begins again in
// /tmp/run.<pid>.1 and so on, to tell the start from what comes after it. The
// program needs its symbols (`-C strip=none`). x86-64 Linux only.
//
// Every function starts with a breakpoint, which its first call takes away.

#define _GNU_SOURCE
#include <elf.h>
#include <errno.h>
#include <fcntl.h>
#include <link.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/uio.h>
#include <ucontext.h>
#include <unistd.h>

#define BREAK 0xCC

typedef struct {
    uint8_t *at;
    const char *name;
    uint8_t was;
} Function;

static Function *functions;
static size_t count;
static int out = -1, part;

static void say(const char *what) {
    perror(what);
    _exit(1);
}

static void next_file(void) {
    char path[4096], ending[16] = "";
    if (part) snprintf(ending, sizeof ending, ".%d", part);
    part++;
    size_t length = snprintf(path, sizeof path, "%s.%d%s", getenv("RECORD"), getpid(), ending);
    if (length >= sizeof path) {
        errno = ENAMETOOLONG;
        say("RECORD");
    }
    int file = open(path, O_CREAT | O_WRONLY | O_APPEND | O_CLOEXEC, 0644);
    if (file < 0) say(path);
    __atomic_store_n(&out, file, __ATOMIC_SEQ_CST);
    for (size_t i = 0; i < count; i++) __atomic_store_n(functions[i].at, BREAK, __ATOMIC_SEQ_CST);
}

static void again(int signal) {
    (void)signal;
    next_file();
}

static void called(int signal, siginfo_t *info, void *context) {
    (void)signal, (void)info;
    greg_t *ip = &((ucontext_t *)context)->uc_mcontext.gregs[REG_RIP];
    uint8_t *at = (uint8_t *)*ip - 1;
    size_t low = 0, high = count;
    while (low < high) {
        size_t middle = (low + high) / 2;
        if (functions[middle].at < at) low = middle + 1;
        else high = middle;
    }
    if (low == count || functions[low].at != at) say("a breakpoint of somebody else");
    // Another thread may have been faster; then there is nothing to tell.
    if (__atomic_exchange_n(at, functions[low].was, __ATOMIC_SEQ_CST) == BREAK) {
        const char *name = functions[low].name;
        struct iovec line[] = {{(void *)name, strlen(name)}, {"\n", 1}};
        if (writev(out, line, 2) != (ssize_t)(line[0].iov_len + 1)) say("write");
    }
    *ip = (greg_t)at;
}

static int by_place(const void *a, const void *b) {
    const uint8_t *x = ((const Function *)a)->at, *y = ((const Function *)b)->at;
    return (x > y) - (x < y);
}

/// The program is the first in the list.
static int open_code(struct dl_phdr_info *program, size_t size, void *base) {
    (void)size;
    *(uint8_t **)base = (uint8_t *)program->dlpi_addr;
    for (int i = 0; i < program->dlpi_phnum; i++) {
        const ElfW(Phdr) *part = &program->dlpi_phdr[i];
        if (part->p_type != PT_LOAD || !(part->p_flags & PF_X)) continue;
        uintptr_t from = program->dlpi_addr + part->p_vaddr, to = from + part->p_memsz;
        from &= ~4095ul;
        if (mprotect((void *)from, to - from, PROT_READ | PROT_WRITE | PROT_EXEC)) say("mprotect");
    }
    return 1;
}

static const uint8_t *map_program(void) {
    int file = open("/proc/self/exe", O_RDONLY | O_CLOEXEC);
    struct stat info;
    if (file < 0 || fstat(file, &info)) say("/proc/self/exe");
    const uint8_t *image = mmap(0, info.st_size, PROT_READ, MAP_PRIVATE, file, 0);
    if (image == MAP_FAILED) say("mmap");
    close(file);
    return image;
}

/// The functions among the symbols of `table`, those of section `text`.
static void read_functions(const uint8_t *image, const ElfW(Shdr) *table, const char *names, int text) {
    uint8_t *base;
    dl_iterate_phdr(open_code, &base);
    const ElfW(Sym) *symbols = (const void *)(image + table->sh_offset);
    size_t all = table->sh_size / sizeof *symbols;
    functions = calloc(all, sizeof *functions);
    if (!functions) say("calloc");
    for (size_t i = 0; i < all; i++) {
        if (ELF64_ST_TYPE(symbols[i].st_info) != STT_FUNC || symbols[i].st_shndx != text) continue;
        uint8_t *at = base + symbols[i].st_value;
        functions[count++] = (Function){at, names + symbols[i].st_name, *at};
    }
    qsort(functions, count, sizeof *functions, by_place);
    // Two names for one place: one breakpoint.
    size_t kept = 0;
    for (size_t i = 0; i < count; i++)
        if (!kept || functions[kept - 1].at != functions[i].at) functions[kept++] = functions[i];
    count = kept;
}

__attribute__((constructor)) static void begin(void) {
    const uint8_t *image = map_program();
    const ElfW(Ehdr) *head = (const void *)image;
    const ElfW(Shdr) *sections = (const void *)(image + head->e_shoff);
    const char *section_names = (const char *)image + sections[head->e_shstrndx].sh_offset;
    const ElfW(Shdr) *table = 0;
    int text = -1;
    for (int i = 0; i < head->e_shnum; i++) {
        if (sections[i].sh_type == SHT_SYMTAB) table = &sections[i];
        if (!strcmp(section_names + sections[i].sh_name, ".text")) text = i;
    }
    // Something else that the program has started.
    if (!table || text < 0) return;
    read_functions(image, table, (const char *)image + sections[table->sh_link].sh_offset, text);
    struct sigaction action = {.sa_sigaction = called, .sa_flags = SA_SIGINFO | SA_NODEFER | SA_ONSTACK};
    if (sigaction(SIGTRAP, &action, 0)) say("sigaction");
    signal(SIGUSR2, again);
    next_file();
}
