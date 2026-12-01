# Temperatures and fans

The **Temperatures** and **Fans** widgets of the home page show what the kernel reports (`/sys/class/hwmon`, then the
thermal zones). Feroxd loads the `drivetemp` module when it starts, so that each disk gives its temperature (named after
the disk, `sda`).

## Machines whose fan the kernel cannot read

On a QNAP NAS (TS-219 and its kin) a small microcontroller sets the fan speed, and no speed in revolutions per minute is
reported. The program `qcontrol` (service `qcontrold`, package `qcontrol`) gives it the speed to use from the
temperature of the board: silent below 32 °C, then low, medium, high, and full speed above 65 °C.

On such a machine:

- the **Fans** widget shows the speed `qcontrol` set last, and the **Temperatures** widget the temperature of the board it
  goes by;
- Feroxd checks every minute that `qcontrol` runs. If it stopped, Feroxd starts it again and writes it in the journal;
  if it cannot, it writes an error in the journal and the widget says that nothing regulates the fan.

Install it with `apt install qcontrol` and enable it with `systemctl enable --now qcontrold`.
