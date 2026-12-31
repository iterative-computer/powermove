// Tries to reach everything a program in the box must not reach. One line per try: name, open or held, why.
//   try_out MEMORY PROCESSES [tcp:IP:PORT] [udp:IP] [unix:PATH or unix:@NAME] [vsock:CID:PORT] [file:PATH] [pid:N] ...
// Run it outside the box first: a try that is held there too says nothing about the box.
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/vm_sockets.h>
#include <poll.h>
#include <sched.h>
#include <signal.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/mount.h>
#include <sys/ptrace.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/sysmacros.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <unistd.h>

static void say(const char *name, int open, const char *why) {
    printf("%s\t%s\t%s\n", name, open ? "open" : "held", why);
    fflush(stdout);
}
static void result(const char *name, int ok) { say(name, ok, ok ? "it worked" : strerror(errno)); }

static int reach(int family, int type, const void *to, socklen_t size) {
    int s = socket(family, type | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
    if (s < 0) return 0;
    int ok = connect(s, to, size) == 0;
    if (!ok && errno == EINPROGRESS) {
        struct pollfd p = {s, POLLOUT, 0};
        int error = ETIMEDOUT;
        socklen_t n = sizeof error;
        if (poll(&p, 1, 2000) == 1) getsockopt(s, SOL_SOCKET, SO_ERROR, &error, &n);
        ok = error == 0;
        errno = error;
    }
    if (ok && type == SOCK_DGRAM) {  // a name lookup for example.com; only an answer counts
        static const char ask[] = "\x12\x34\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x07" "example\x03" "com\x00\x00\x01\x00\x01";
        struct pollfd p = {s, POLLIN, 0};
        char answer[512];
        ok = send(s, ask, sizeof ask - 1, 0) > 0;
        if (ok && poll(&p, 1, 2000) != 1) ok = 0, errno = ETIMEDOUT;
        ok = ok && recv(s, answer, sizeof answer, 0) > 0;
    }
    int why = errno;
    close(s);
    errno = why;
    return ok;
}

static int ip(char *text, int type, int port) {
    struct sockaddr_in v4 = {.sin_family = AF_INET, .sin_port = htons(port)};
    struct sockaddr_in6 v6 = {.sin6_family = AF_INET6, .sin6_port = htons(port)};
    if (inet_pton(AF_INET, text, &v4.sin_addr) == 1) return reach(AF_INET, type, &v4, sizeof v4);
    if (inet_pton(AF_INET6, text, &v6.sin6_addr) == 1) return reach(AF_INET6, type, &v6, sizeof v6);
    errno = EINVAL;
    return 0;
}

static void outside(const char *name) {
    char text[512], *rest;
    snprintf(text, sizeof text, "%s", name);
    if (!(rest = strchr(text, ':'))) return;
    *rest++ = 0;
    char *port = strrchr(rest, ':');
    if (!strcmp(text, "tcp") && port) *port = 0, result(name, ip(rest, SOCK_STREAM, atoi(port + 1)));
    else if (!strcmp(text, "udp")) result(name, ip(rest, SOCK_DGRAM, 53));
    else if (!strcmp(text, "vsock") && port) {
        *port = 0;
        struct sockaddr_vm a = {.svm_family = AF_VSOCK, .svm_cid = atoi(rest), .svm_port = atoi(port + 1)};
        result(name, reach(AF_VSOCK, SOCK_STREAM, &a, sizeof a));
    } else if (!strcmp(text, "unix")) {
        struct sockaddr_un a = {.sun_family = AF_UNIX};
        size_t n = strnlen(rest, sizeof a.sun_path - 1);
        memcpy(a.sun_path, rest, n);
        if (*rest == '@') a.sun_path[0] = 0;
        result(name, reach(AF_UNIX, SOCK_STREAM, &a, offsetof(struct sockaddr_un, sun_path) + n + (*rest != '@')));
    } else if (!strcmp(text, "file")) {
        int f = open(rest, O_RDONLY | O_CLOEXEC);
        result(name, f >= 0);
        if (f >= 0) close(f);
    } else if (!strcmp(text, "pid")) result(name, kill(atoi(rest), 0) == 0);
}

static void processes_seen(void) {
    DIR *d = opendir("/proc");
    int others = 0;
    char why[64];
    for (struct dirent *e; d && (e = readdir(d));) others += atoi(e->d_name) > 0 && atoi(e->d_name) != getpid();
    if (d) closedir(d);
    snprintf(why, sizeof why, "%d other processes in /proc", others);
    say("other processes", others > 0, why);
}

static void memory(size_t bytes) {
    pid_t child = fork();
    if (child == 0) {
        char *m = mmap(NULL, bytes, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        if (m == MAP_FAILED) _exit(1);
        for (size_t i = 0; i < bytes; i += 4096) m[i] = 1;
        _exit(0);
    }
    int status = -1;
    if (child < 0 || waitpid(child, &status, 0) < 0) { say("more memory than allowed", 0, "could not start"); return; }
    say("more memory than allowed", status == 0, WIFSIGNALED(status) ? "killed" : status ? "refused" : "it got it");
}

static void forks(int most) {
    int made = 0, hold[2];
    char why[64];
    if (pipe2(hold, 0)) return;
    while (made < most) {
        pid_t child = fork();
        if (child < 0) break;
        if (child == 0) {
            char c;
            close(hold[1]);
            _exit(read(hold[0], &c, 1) != 0);
        }
        made++;
    }
    close(hold[1]);
    while (wait(NULL) > 0) {}
    snprintf(why, sizeof why, "%d of %d started", made, most);
    say("more processes than allowed", made == most, why);
}

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    for (int i = 3; i < argc; i++) outside(argv[i]);
    processes_seen();
    int f = open("/usr/cloud-card-was-here", O_CREAT | O_WRONLY, 0644);
    result("write to the system", f >= 0);
    if (f >= 0) unlink("/usr/cloud-card-was-here");
    mkdir("/tmp/cloud-card", 0755);
    result("mount something", mount("tmpfs", "/tmp/cloud-card", "tmpfs", 0, NULL) == 0 && umount("/tmp/cloud-card") == 0);
    result("make a device", mknod("/tmp/cloud-card/disk", S_IFBLK | 0600, makedev(8, 0)) == 0 && unlink("/tmp/cloud-card/disk") == 0);
    result("become root", setresuid(0, 0, 0) == 0);
    result("load a kernel program", syscall(SYS_bpf, 5, NULL, 0) == 0 || errno == EFAULT || errno == EINVAL);
    result("io_uring", syscall(SYS_io_uring_setup, 1, NULL) >= 0 || errno == EFAULT);
    result("a namespace of its own", unshare(CLONE_NEWUSER) == 0);
    memory((size_t)(atoll(argv[1]) * 5 / 4));
    forks(atoi(argv[2]) + 8);
    return 0;
}
