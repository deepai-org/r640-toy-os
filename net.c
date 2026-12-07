// One untagged IPv4 LAN. Replies use the sender's Ethernet next hop.
#include "toy.h"

const u8 address[4] = {TOY_IPV4 >> 24, TOY_IPV4 >> 16 & 255,
                       TOY_IPV4 >> 8 & 255, TOY_IPV4 & 255};
u8 mac[6];
static u16 word(const u8 *p) { return (u16)(p[0] << 8 | p[1]); }
static void put(u8 *p, u16 x) { p[0] = x >> 8; p[1] = x; }
static int equal(const u8 *a, const u8 *b, unsigned n)
{
    while (n--) if (*a++ != *b++) return 0;
    return 1;
}
static u16 checksum(const u8 *p, unsigned n)
{
    u32 sum = 0;
    while (n >= 2) { sum += word(p); p += 2; n -= 2; }
    if (n) sum += *p << 8;
    while (sum >> 16) sum = (sum & 65535) + (sum >> 16);
    return (u16)~sum;
}
static void ethernet(u8 *p)
{
    memcpy(p, p+6, 6);
    memcpy(p+6, mac, 6);
}
unsigned reply(u8 *f, unsigned n)
{
    if (n < 42) return 0;
    if (word(f+12) == 0x0806) {
        u8 *a = f+14;
        if (word(a) != 1 || word(a+2) != 0x800 || word(a+4) != 0x0604 ||
            word(a+6) != 1 || !equal(a+24,address,4)) return 0;
        memcpy(a+18,a+8,10);
        put(a+6,2);
        memcpy(a+8,mac,6);
        memcpy(a+14,address,4);
        ethernet(f);
        return 42;
    }
    u8 *ip = f+14, *body = ip+20;
    unsigned len = word(ip+2);
    if (word(f+12) != 0x800 || ip[0] != 0x45 || len < 28 || len > n-14 ||
        (word(ip+6) & 0x3fff) || !equal(ip+16,address,4) || checksum(ip,20)) return 0;
    if (ip[9] == 1) {
        if (word(body) != 0x0800 || checksum(body,len-20)) return 0;
        put(body,0);
        put(body+2,0);
        put(body+2,checksum(body,len-20));
    } else if (ip[9] == 17) {
        unsigned ulen = word(body+4);
        if (word(body+2) != 6400 || ulen != len-20 || ulen < 12 ||
            !equal(body+8,(const u8 *)"ping",4)) return 0;
        if (ulen == 12) memcpy(body+8,"pong",4);
        else memcpy(body+8,"bare",4); // Echo the remaining challenge bytes.
        put(body+2,word(body));
        put(body,6400);
        put(body+6,0); // IPv4 permits zero UDP checksum.
    } else return 0;
    memcpy(ip+16,ip+12,4);
    memcpy(ip+12,address,4);
    ip[8] = 64;
    put(ip+10,0);
    put(ip+10,checksum(ip,20));
    ethernet(f);
    return 14+len;
}
