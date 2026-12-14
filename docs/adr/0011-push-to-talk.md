# ADR 0011: Push-to-talk through the GlobalShortcuts portal

- Status: Accepted
- Date: 2026-12-14
- Amends: ADR 0009

## Context

ADR 0009 chose voice activation only. Users asked for push-to-talk: in
loud rooms, with open microphones or in games, voice activation either
cuts words or transmits noise.

Push-to-talk needs a key that works while another application has focus.
Wayland gives clients no global keyboard access. The options are:

- the `org.freedesktop.portal.GlobalShortcuts` portal, supported by KDE
  Plasma, GNOME 48 and later, and Hyprland;
- reading `/dev/input` directly, which needs membership in the `input`
  group and would let the client read every keystroke, including
  passwords;
- X11 key grabs, which do not work for Wayland applications.

## Decision

brabbel has two transmit modes, voice activation (the default, ADR 0009)
and push-to-talk. The mode is a persistent setting.

In push-to-talk mode brabbel binds one shortcut, `push-to-talk`, through
the GlobalShortcuts portal. The desktop asks the user to choose the key;
brabbel suggests none. `Activated` starts and `Deactivated` stops
transmission, followed by a release delay of 50 ms so the end of a word
is not cut off. Noise suppression still applies, the level gate does
not.

A "hold to talk" button in the voice bar does the same with the mouse.
It is the fallback when the desktop has no GlobalShortcuts portal.

The portal is used through `ashpd` with its `async-io` backend, so the
portal code runs on the GTK main loop next to the widgets it updates.
Outside Flatpak brabbel registers its application ID with the host portal
registry first, so the desktop can remember the chosen key.

## Consequences

- Push-to-talk works on Wayland without extra permissions.
- On desktops without the portal (older GNOME, some window managers),
  only the on-screen button works. The settings show this.
- Changing the key is done in the desktop's own dialog or settings;
  brabbel opens that dialog where the portal supports it (version 2).
