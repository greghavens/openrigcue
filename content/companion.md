+++
title = "Use the browser interface on another device"
summary = "Open the phone-friendly controls on a trusted network and troubleshoot connection errors."
group = "app"
order = 4
keywords = "mobile companion phone tablet webui remote browser 127.0.0.1 localhost refused connect"
related = ["app-startup", "service", "settings"]
+++

## Connect from a phone or tablet

1. Start OpenRigCue on the Linux rig computer.
2. Confirm `http://127.0.0.1:33733` opens on that computer. Use your configured port if it differs.
3. On a phone or tablet on the same trusted LAN, open `http://<rig-PC-IP>:33733`. Use the rig computer’s LAN IP and the same port.
4. Add the page to your home screen or bookmarks if you use it regularly.

The browser UI can control rig outputs and has no built-in access authentication. Keep it on a trusted local network and avoid publishing the port from your router.

## When the page refuses to connect

If localhost also fails, start the app or check its logs and configured web port. If only the phone fails, make sure it is on the same network and check the Linux firewall and Wi-Fi client isolation settings. If the page loads but never updates, try a direct connection on the LAN and make sure a proxy or network filter is allowing the app’s WebSocket.
