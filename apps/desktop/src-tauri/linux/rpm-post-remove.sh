#!/bin/sh
# Tauri lists the resource root and files in the RPM, not all intermediate
# directories. Remove only empty package directories, only on final erase.
if [ "${1:-0}" = 0 ] && [ -d '/usr/lib/Float DAW' ] && [ ! -L '/usr/lib/Float DAW' ]; then
  find '/usr/lib/Float DAW' -depth -type d -empty -delete
fi
