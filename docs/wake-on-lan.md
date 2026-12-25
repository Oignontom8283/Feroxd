# Wake-on-LAN

Turns this machine on from the network when it is off.

## Turning it on

**Settings → Wake-on-LAN**, tick the network card. From a shell:

```
feroxd wol status
feroxd wol on eth0
feroxd wol off eth0
```

It needs `ethtool` (**Settings**, services). Feroxd writes the unit `feroxd-wol.service`, which arms the card at every
shutdown. On a QNAP NAS with `qcontrol`, the microcontroller of the board is told too, its EuP power saving and its
timed wake-up are turned off.

## Waking it

Send a magic packet to the MAC address shown beside the card, from a machine of the same network: the **Devices** page
of another Feroxd, or any Wake-on-LAN program.

- A power cut disarms the network card. On a QNAP NAS with `qcontrol`, turning Wake-on-LAN on also makes it start by
  itself when the power returns after a cut while it was running, and the card is armed again from the next shutdown. A
  NAS that was already off when the power failed stays off and may have to be turned on by hand. On other machines, look
  for the "restore on AC power loss" setting of the firmware.
- The network card of a machine that is shut down by its own button, or by another system, may not be armed.
- Some Wi-Fi equipment does not pass magic packets on: send them from a wired machine then.
