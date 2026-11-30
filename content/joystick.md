+++
title = "Use a joystick as a motion source"
summary = "Assign axes, check their travel and tune a profile for games with limited telemetry."
group = "telemetry"
order = 99
keywords = "joystick function workaround unsupported games wheel gamepad axes directinput SDL2 evdev"
related = ["shortcuts", "motion-tuning", "no-telemetry"]
+++

## Calibrate and assign inputs

Connect the controller and confirm Linux can read it. Open **Hardware → Joystick**, create or select a profile, then assign the physical axes or buttons for the desired motion inputs. Move one control at a time while capturing it. Use the meters to check neutral, endpoints and direction.

## Check the response gradually

Select the joystick input where appropriate and start with low motion output. Increase travel slowly and stop if movement is reversed, extreme or jittery. Check the assigned axis mode, inversion and dead zone. Save the joystick profile for reuse.

A local controller reports what you do with the controls. It can substitute for missing inputs and won’t contain game-generated data such as tire slip or a landing impact unless another source provides it.
