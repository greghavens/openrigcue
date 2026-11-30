+++
title = "Set up and troubleshoot Yaw platforms"
summary = "Choose Yaw VR, Yaw2 or Yaw3 and verify the rig’s network connection."
group = "motion"
order = 99
keywords = "YawVR Yaw 2 Yaw 3 network platform Wi-Fi IP not connecting"
related = ["motion-setup", "motion-faults", "diagnostics"]
+++

## Reach the controller

Complete first-time setup with the manufacturer’s tools and verify the platform is awake. Put it on the same trusted network as the OpenRigCue computer. Confirm its IP address at the router or using the manufacturer’s controller interface.

## Select and test

In **Hardware → Hardware**, select the Yaw model that matches the controller generation and use the appropriate network settings. Close another app that might have an active controller session. Save, confirm connection and do a supervised low-output test with the physical stop in reach.

## If the platform disappears

Check Wi-Fi signal, guest-network isolation, the controller’s current address and firewall rules. A DHCP reservation can keep the controller address stable. If manual control in the vendor tools also fails, resolve that connection or hardware issue before tuning.
