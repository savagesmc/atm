// Builds a clean Windows 11 Pro ARM64 Vagrant box for Parallels Desktop on Apple Silicon.
// The box contains only a local "vagrant" account, WinRM, and the Windows dev toolchain
// that ../provision-windows.ps1 installs. Run it through ./build-box.sh.

packer {
  required_version = ">= 1.9.0"
  required_plugins {
    parallels = {
      version = ">= 1.2.1"
      source  = "github.com/parallels/parallels"
    }
    vagrant = {
      version = ">= 1.1.0"
      source  = "github.com/hashicorp/vagrant"
    }
  }
}

variable "iso_url" {
  type        = string
  description = "Path or URL of the Windows 11 ARM64 ISO from Microsoft."
}

variable "iso_checksum" {
  type        = string
  description = "Checksum of the ISO, for example sha256:<hex>."
}

variable "cpus" {
  type    = number
  default = 4
}

variable "memory_mb" {
  type    = number
  default = 8192
}

variable "disk_size_mb" {
  type    = number
  default = 131072
}

variable "box_output" {
  type    = string
  default = "output/windows-11-arm64-parallels.box"
}

locals {
  vm_name = "packer-win11-arm64-dev"
}

source "parallels-iso" "win11_arm64" {
  vm_name          = local.vm_name
  output_directory = "output/vm"
  guest_os_type    = "win-11"

  iso_url      = var.iso_url
  iso_checksum = var.iso_checksum

  cpus      = var.cpus
  memory    = var.memory_mb
  disk_size = var.disk_size_mb
  disk_type = "expand"

  parallels_tools_flavor = "win-arm"
  parallels_tools_mode   = "attach"

  cd_files = [
    "${path.root}/answer_files/Autounattend.xml",
    "${path.root}/answer_files/bootstrap.ps1",
  ]
  cd_label = "PACKER"

  # Keep the Parallels win-11 UEFI Secure Boot defaults. The ARM64 ISO boot loader is
  # Microsoft-signed, and disabling Secure Boot makes Parallels reject it.
  prlctl = [
    ["set", "{{ .Name }}", "--tpm", "on"],
    ["set", "{{ .Name }}", "--startup-view", "headless"],
  ]

  # Isolation turns off shared folders, shared profile, and clipboard in the exported box.
  prlctl_post = [
    ["set", "{{ .Name }}", "--isolate-vm", "on"],
  ]

  communicator   = "winrm"
  winrm_username = "vagrant"
  winrm_password = "vagrant"
  winrm_timeout  = "2h"
  winrm_insecure = true
  winrm_use_ssl  = false

  shutdown_command = "shutdown /s /t 5 /f /d p:4:1 /c \"Packer shutdown\""
  shutdown_timeout = "30m"
}

build {
  sources = ["source.parallels-iso.win11_arm64"]

  provisioner "powershell" {
    script = "${path.root}/scripts/debloat.ps1"
  }

  provisioner "windows-restart" {
    restart_timeout = "30m"
  }

  # Install the dev toolchain into the image so `vagrant up` only verifies it.
  provisioner "powershell" {
    script            = "${path.root}/../provision-windows.ps1"
    elevated_user     = "vagrant"
    elevated_password = "vagrant"
  }

  provisioner "windows-restart" {
    restart_timeout = "30m"
  }

  provisioner "powershell" {
    script            = "${path.root}/scripts/cleanup.ps1"
    elevated_user     = "vagrant"
    elevated_password = "vagrant"
  }

  post-processor "vagrant" {
    output               = var.box_output
    vagrantfile_template = "${path.root}/box-Vagrantfile"
    compression_level    = 6
  }
}
