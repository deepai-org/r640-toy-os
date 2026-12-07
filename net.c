// One untagged IPv4 LAN. Replies use the sender's Ethernet next hop.
#include "toy.h"

static const u8 address[4] = {TOY_IPV4 >> 24, TOY_IPV4 >> 16 & 255, TOY_IPV4 >> 8 & 255,
                              TOY_IPV4 & 255};
u8 mac[6];
// Byte offsets in the wire headers. Multi-byte fields are big endian.
enum { ETH_IPV4 = 0x0800, ETH_ARP = 0x0806, PROTO_ICMP = 1, PROTO_UDP = 17, TOY_PORT = 6400 };
enum { ETH_TYPE = 12, ETH_HEADER = 14 };
enum {
    ARP_PROTOCOL = 2,
    ARP_ADDR_SIZES = 4,
    ARP_OPERATION = 6,
    ARP_SENDER_MAC = 8,
    ARP_SENDER_IP = 14,
    ARP_TARGET_MAC = 18,
    ARP_TARGET_IP = 24,
    ARP_SIZE = 28
};
enum {
    IP_LENGTH = 2,
    IP_FRAGMENT = 6,
    IP_TTL = 8,
    IP_PROTOCOL = 9,
    IP_CHECKSUM = 10,
    IP_SOURCE = 12,
    IP_DEST = 16,
    IPV4_HEADER = 20,
    UDP_HEADER = 8
};

static u16 read_be16(const u8 *p)
{
    return (u16)(p[0] << 8 | p[1]);
}
static void write_be16(u8 *p, u16 x)
{
    p[0] = x >> 8;
    p[1] = x;
}
static int bytes_equal(const u8 *a, const u8 *b, unsigned n)
{
    while (n--)
        if (*a++ != *b++)
            return 0;
    return 1;
}
// Internet checksum: add network-order words, fold carries, then complement.
static u16 checksum(const u8 *p, unsigned n)
{
    u32 sum = 0;
    while (n >= 2) {
        sum += read_be16(p);
        p += 2;
        n -= 2;
    }
    if (n)
        sum += *p << 8;
    while (sum >> 16)
        sum = (sum & 65535) + (sum >> 16);
    return (u16)~sum;
}
static void address_reply_frame(u8 *p)
{
    memcpy(p, p + 6, 6);
    memcpy(p + 6, mac, 6);
}
unsigned build_reply(u8 *frame, unsigned frame_size)
{
    if (frame_size < ETH_HEADER + IPV4_HEADER + UDP_HEADER)
        return 0;
    u16 ether_type = read_be16(frame + ETH_TYPE);
    if (ether_type == ETH_ARP) {
        u8 *arp = frame + ETH_HEADER;
        // Ethernet hardware type 1; 6-byte MAC and 4-byte IP; operation 1 requests a mapping.
        if (read_be16(arp) != 1 || read_be16(arp + ARP_PROTOCOL) != ETH_IPV4 ||
            read_be16(arp + ARP_ADDR_SIZES) != 0x0604 || read_be16(arp + ARP_OPERATION) != 1 ||
            !bytes_equal(arp + ARP_TARGET_IP, address, 4))
            return 0;
        // The requester becomes the target. MAC and IPv4 occupy ten adjacent bytes.
        memcpy(arp + ARP_TARGET_MAC, arp + ARP_SENDER_MAC, 10);
        write_be16(arp + ARP_OPERATION, 2);
        memcpy(arp + ARP_SENDER_MAC, mac, 6);
        memcpy(arp + ARP_SENDER_IP, address, 4);
        address_reply_frame(frame);
        return ETH_HEADER + ARP_SIZE;
    }
    u8 *ip = frame + ETH_HEADER, *payload = ip + IPV4_HEADER;
    unsigned ip_length = read_be16(ip + IP_LENGTH);
    // 0x45 means IPv4 with a five-word header. Reject fragments (MF or nonzero offset).
    if (ether_type != ETH_IPV4 || ip[0] != 0x45 || ip_length < IPV4_HEADER + UDP_HEADER ||
        ip_length > frame_size - ETH_HEADER || (read_be16(ip + IP_FRAGMENT) & 0x3fff) ||
        !bytes_equal(ip + IP_DEST, address, 4) || checksum(ip, IPV4_HEADER))
        return 0;
    // An echo reply keeps the identifier, sequence number and caller data.
    if (ip[IP_PROTOCOL] == PROTO_ICMP) {
        if (read_be16(payload) != 0x0800 || checksum(payload, ip_length - IPV4_HEADER))
            return 0;
        write_be16(payload, 0);
        write_be16(payload + 2, 0);
        write_be16(payload + 2, checksum(payload, ip_length - IPV4_HEADER));
    } else if (ip[IP_PROTOCOL] == PROTO_UDP) {
        unsigned udp_length = read_be16(payload + 4);
        if (read_be16(payload + 2) != TOY_PORT || udp_length != ip_length - IPV4_HEADER ||
            udp_length < UDP_HEADER + 4 ||
            !bytes_equal(payload + UDP_HEADER, (const u8 *)"ping", 4))
            return 0;
        if (udp_length == UDP_HEADER + 4)
            memcpy(payload + UDP_HEADER, "pong", 4);
        else
            memcpy(payload + UDP_HEADER, "bare", 4); // Echo the remaining challenge bytes.
        // Reply to the original source port.
        write_be16(payload + 2, read_be16(payload));
        write_be16(payload, TOY_PORT);
        write_be16(payload + 6, 0); // IPv4 permits zero UDP checksum.
    } else
        return 0;
    memcpy(ip + IP_DEST, ip + IP_SOURCE, 4);
    memcpy(ip + IP_SOURCE, address, 4);
    ip[IP_TTL] = 64;
    write_be16(ip + IP_CHECKSUM, 0);
    write_be16(ip + IP_CHECKSUM, checksum(ip, IPV4_HEADER));
    address_reply_frame(frame);
    return ETH_HEADER + ip_length;
}
