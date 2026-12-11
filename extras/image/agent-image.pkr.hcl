# The oodi agent image: the Ubuntu cloud image, provisioned by the shared
# scripts in this directory. Run through build.sh (`just image ARCH`), which
# fetches the inputs and passes these variables.
packer {
  required_plugins {
    qemu = {
      source  = "github.com/hashicorp/qemu"
      version = "~> 1.1"
    }
  }
}

variable "arch" {
  type = string
  validation {
    condition     = contains(["amd64", "arm64"], var.arch)
    error_message = "The arch is amd64 or arm64."
  }
}
variable "base_image" { type = string }
variable "base_checksum" { type = string }
variable "oodi_binary" { type = string }
variable "output_dir" { type = string }
variable "name" { type = string }
# kvm on Linux, hvf on macOS, tcg without either (slow).
variable "accelerator" { type = string }
variable "efi_code" {
  type    = string
  default = ""
}
variable "efi_vars" {
  type    = string
  default = ""
}
variable "password" {
  type      = string
  sensitive = true
}

locals {
  arm64 = var.arch == "arm64"
  # cloud-init's NoCloud seed, served over Packer's HTTP server: a password
  # for the build's SSH login, which clean-image.sh locks.
  user_data = <<-EOF
    #cloud-config
    password: ${var.password}
    chpasswd: { expire: false }
    ssh_pwauth: true
  EOF
}

source "qemu" "image" {
  disk_image   = true
  iso_url      = var.base_image
  iso_checksum = var.base_checksum
  # Virtual size; the root partition grows to it at boot.
  disk_size          = "20G"
  format             = "qcow2"
  disk_interface     = "virtio"
  disk_discard       = "unmap"
  disk_detect_zeroes = "unmap"
  # qemu-img convert -c, leaving out the blocks clean-image.sh trimmed.
  disk_compression = true

  qemu_binary  = local.arm64 ? "qemu-system-aarch64" : "qemu-system-x86_64"
  machine_type = local.arm64 ? "virt" : "q35"
  accelerator  = var.accelerator
  # Emulated arm64 checks pointer authentication with QEMU's own cipher,
  # much faster than the architected one.
  cpu_model  = var.accelerator != "tcg" ? "host" : (local.arm64 ? "max,pauth-impdef=on" : "max")
  cpus       = 4
  memory     = 4096
  net_device = "virtio-net"
  headless   = true

  efi_boot          = local.arm64
  efi_firmware_code = local.arm64 ? var.efi_code : null
  efi_firmware_vars = local.arm64 ? var.efi_vars : null

  http_content = {
    "/meta-data" = "instance-id: oodi-image-build\n"
    "/user-data" = local.user_data
  }
  qemuargs = [
    ["-smbios", "type=1,serial=ds=nocloud;s=http://{{ .HTTPIP }}:{{ .HTTPPort }}/"],
  ]

  communicator     = "ssh"
  ssh_username     = "ubuntu"
  ssh_password     = var.password
  ssh_timeout      = "30m"
  shutdown_command = "sudo shutdown -P now"

  output_directory = var.output_dir
  vm_name          = var.name
}

build {
  sources = ["source.qemu.image"]

  # Status 2 is done with recoverable errors, as on every 26.04 boot.
  provisioner "shell" {
    inline = ["cloud-init status --wait >/dev/null; s=$?; [ $s -eq 0 ] || [ $s -eq 2 ]"]
  }

  provisioner "shell" {
    inline = ["mkdir -p /tmp/oodi-image"]
  }
  provisioner "file" {
    sources = [
      "${path.root}/provision.sh",
      "${path.root}/install-agents.sh",
      "${path.root}/provision-image.sh",
      "${path.root}/firstboot.sh",
      "${path.root}/oodi-firstboot.service",
      "${path.root}/motd.sh",
      "${path.root}/clean-image.sh",
    ]
    destination = "/tmp/oodi-image/"
  }
  provisioner "file" {
    source      = var.oodi_binary
    destination = "/tmp/oodi-image/oodi"
  }

  provisioner "shell" {
    execute_command = "sudo -S env {{ .Vars }} bash -eu {{ .Path }}"
    inline = [
      "bash /tmp/oodi-image/provision.sh",
      "bash /tmp/oodi-image/provision-image.sh /tmp/oodi-image/oodi",
      "bash /tmp/oodi-image/clean-image.sh",
    ]
  }
}
