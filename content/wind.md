+++
title = "Set up and tune wind fans"
summary = "Configure wind hardware, map speed to fan output and fix common fan faults."
group = "effects"
order = 99
keywords = "Wind Kit hurricane fans blowers power wind curve Max Speed left right center not spinning Intelibox"
related = ["usb-devices", "pedal-haptics", "no-telemetry"]
+++

## Connect and select the controller

Connect the fan or blower and its approved power supply according to the manufacturer’s instructions. Configure the supported controller in **Hardware → Hardware**. Open **Tuning → Wind** and use the available test to check correct operation.

## Map speed to power

Set **Max Speed** and **Wind Curving** for the game or vehicle, then use **Power Range** to fit the hardware’s comfortable operating range. Start with low power. Test low and high speeds in a repeatable session. If left/right or center channels are configured, test their response individually before combining them.

## Fan is off, full speed or pulsing

Check power, channel assignments and the controller connection first. If a fan spins in test mode but stays idle in play, look for changing speed in **Games → Telemetry**. If it stays near full output, check the max-speed setting, power range and active profile. A fan and a blower can have different minimum usable output even on the same controller.
