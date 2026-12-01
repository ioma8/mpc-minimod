group "default" {
  targets = ["minimod"]
}

target "minimod" {
  matrix = {
    firmware = ["1.3", "1.4"]
    variant  = ["standard", "dictation"]
  }
  name      = "minimod-${replace(firmware, ".", "-")}-${variant}"
  platforms = ["linux/arm64"]
  args = {
    FIRMWARE = firmware
    VARIANT  = variant
  }
  output = ["type=local,dest=dist/minimod-${firmware}-${variant}"]
}
