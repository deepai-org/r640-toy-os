#include <poll.h>
#include <sys/socket.h>
#include <netinet/in.h>
#include <unistd.h>

int main(void) {
    int s = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in addr = {.sin_family = AF_INET, .sin_port = htons(8080)};
    struct pollfd p = {.fd=s, .events=POLLIN};
    if (s < 0 || bind(s,(void *)&addr,sizeof(addr)) || listen(s,1) ||
        poll(&p,1,20) != 0 || p.revents != 0) return 1;
    close(s);
    return 0;
}
