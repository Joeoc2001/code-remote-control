#!/bin/bash
set -euo pipefail

fail() {
  echo "GPU check failed: $1" >&2
  exit 1
}

vulkan_summary_without_a_display() {
  env -u DISPLAY vulkaninfo --summary
}

gpus="$(nvidia-smi -L 2>&1)" || fail "nvidia-smi does not work: $gpus"
grep -q '^GPU [0-9]' <<< "$gpus" || fail "nvidia-smi lists no GPU: $gpus"

vulkan="$(vulkan_summary_without_a_display 2>&1)" || fail "Vulkan does not work: $vulkan"
grep -q 'DRIVER_ID_NVIDIA_PROPRIETARY' <<< "$vulkan" \
  || fail "Vulkan offers no NVIDIA device, only: $(sed -n 's/^\s*deviceName\s*= //p' <<< "$vulkan" | paste -sd ',')"

echo "$gpus"
