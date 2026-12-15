#!/bin/sh
# Double-click in Finder: installs the DeviceLab guest agent (asks for your password).
cd "$(dirname "$0")" || exit 1
sudo sh ./install-agent.sh
printf 'Press Return to close. '
read -r _
