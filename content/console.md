+++
title = "Connect a PlayStation or Xbox game"
summary = "Send console telemetry to the Linux computer that drives the rig."
group = "telemetry"
order = 4
keywords = "PS4 PS5 Xbox One Xbox Series PC LAN network IP console Meta Quest"
related = ["no-telemetry", "udp-forwarding", "companion"]
+++

## Put the console and Linux PC on the same network

Use Ethernet or Wi-Fi on the same local network. Get the PC’s local IPv4 address, for example via the desktop network settings or `ip -4 addr`. Open **Games → Console** and choose **Setup** for the title. Keep OpenRigCue running on the PC.

## Configure the title

Follow the title’s instructions for enabling its telemetry protocol and selecting a destination. When the game has a destination field, enter the Linux PC’s LAN address and the port shown in the setup dialog. Some PlayStation titles use a discovery handshake, so follow their guide even if the game has no destination field.

Start an active session and confirm a changing stream before tuning the rig. If there is no data, check whether guest Wi-Fi, client isolation, a VPN or a firewall is restricting traffic. Allow only the game’s required UDP traffic on your trusted network.

## Supported console titles

Use the **Console** filter in the [compatibility catalog](@site/compatibility/#games). See the dedicated guides for [Gran Turismo](@support/games/gran-turismo/), [Forza](@support/games/forza/), [F1](@support/games/f1/), [Project CARS](@support/games/project-cars/) and [Assetto Corsa on PS4](@support/games/assetto-corsa-console/).
