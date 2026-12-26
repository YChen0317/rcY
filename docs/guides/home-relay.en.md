# Run rc-relay on a home connection

[简体中文](home-relay.md) · **English** · [Relay setup and administration](../../apps/rc-relay/README.en.md)

A Raspberry Pi, Linux board or small server can host a relay. Check whether clients outside your home can reach the machine before deploying the container.

## Check external access

| Home connection | Requirements |
| --- | --- |
| Public IPv4 | Your router can forward incoming ports to the relay host and your ISP allows inbound traffic |
| Public IPv6 only | The relay host has a globally routable IPv6 address and each remote client has a working IPv6 route |
| Carrier-grade NAT without usable public IPv6 | Port forwarding on your router alone usually cannot provide inbound access. Ask your ISP about a public address or use an externally reachable server |

IPv6 availability varies between mobile, campus and office networks. Test from the network you plan to use. A successful connection over home Wi-Fi only confirms local access.

## Configure inbound traffic and DNS

1. Allow `7843/TCP`, `7843/UDP` and `7842/UDP` to the relay host on the router and host firewall. Forward IPv4 ports on the NAT router and set inbound rules for IPv6. If both the ISP modem and router perform NAT, check both devices.
2. For a fixed address use the default configuration. If the address changes, configure dynamic DNS to update the A or AAAA records. Publish only reachable addresses.
3. In the [Compose file](../../apps/rc-relay/deploy/docker-compose.yml), enable this block under `services.rc-relay` and substitute your domain. Keep the existing data volume.

```yaml
environment:
  RC_RELAY_PUBLIC: "relay.example.com"
```

Follow the [deployment steps](../../apps/rc-relay/README.en.md#docker-deployment) to start the service and add the relay code on each device. Run network diagnostics from an external network to confirm connectivity. Keep the relay code and data volume private.
