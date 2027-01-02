# Copyright 2027 V01D-RST
#
# Licensed under the Apache License, Version 2.0 (the "License");
# you may not use this file except in compliance with the License.
# You may obtain a copy of the License at
#
#     http://www.apache.org/licenses/LICENSE-2.0
#
# Unless required by applicable law or agreed to in writing, software
# distributed under the License is distributed on an "AS IS" BASIS,
# WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
# See the License for the specific language governing permissions and
# limitations under the License.

# Tests for Get-HardwareInventory.ps1. Runs on any OS with PowerShell 7:
#   pwsh -NoProfile -File tools/hwinfo/tests/Test-HardwareInventory.ps1
# Windows data sources are replaced by fakes that model a hybrid-CPU laptop with
# an NVIDIA GPU. They are seeded with fake personal data ("canaries") that must
# never reach the report. This does NOT prove the script works on real Windows.

$ErrorActionPreference = 'Stop'
$script = Join-Path (Split-Path $PSScriptRoot -Parent) 'Get-HardwareInventory.ps1'
$out = Join-Path ([IO.Path]::GetTempPath()) ('hwinfo-test-' + [guid]::NewGuid().ToString('N'))
$null = [IO.Directory]::CreateDirectory($out)

function Check([string]$Name, [bool]$Ok, $Detail = '') {
    if ($Ok) { $global:passedCount++; Write-Host "ok    $Name" }
    else { $global:failedCount++; Write-Host "FAIL  $Name  $Detail" }
}
$global:passedCount = 0; $global:failedCount = 0

# --- Fakes -------------------------------------------------------------------
$canaries = @('CANARYSERIAL', 'CANARYUSER', 'CANARYHOST', 'CANARYPHONE', '00:11:22:33:44:55')
$env:USERNAME = 'CANARYUSER'; $env:COMPUTERNAME = 'CANARYHOST'; $env:firmware_type = 'UEFI'
$global:queries = New-Object System.Collections.ArrayList

function New-Pnp($Id, $Name, $Class, $Service, $Hw, $Compat) {
    [pscustomobject]@{ PNPDeviceID = $Id; DeviceID = $Id; Name = $Name; PNPClass = $Class; Service = $Service
        HardwareID = [string[]]$Hw; CompatibleID = [string[]]$Compat; ConfigManagerErrorCode = 0 }
}
$igpu = 'PCI\VEN_8086&DEV_4688&SUBSYS_3E1D17AA&REV_0C\3&11583659&0&10'
$dgpu = 'PCI\VEN_10DE&DEV_28E1&SUBSYS_3E1D17AA&REV_A1\4&CANARYSERIAL&0&0008'
$root = 'PCI\VEN_8086&DEV_460D&SUBSYS_3E1D17AA&REV_02\3&11583659&0&08'
$i2c = 'ACPI\ELAN06FA\4&CANARYSERIAL&0'
$tp = 'HID\ELAN06FA&COL02\5&CANARYSERIAL&0&0001'
$global:pnp = @(
    New-Pnp $igpu 'Intel(R) UHD Graphics' 'Display' 'igfxn' @('PCI\VEN_8086&DEV_4688&SUBSYS_3E1D17AA&REV_0C', 'PCI\VEN_8086&DEV_4688&CC_030000') @('PCI\VEN_8086&CC_0300')
    New-Pnp $dgpu 'NVIDIA GeForce RTX 4050 Laptop GPU' 'Display' 'nvlddmkm' @('PCI\VEN_10DE&DEV_28E1&SUBSYS_3E1D17AA&REV_A1', 'PCI\VEN_10DE&DEV_28E1&CC_030000') @('PCI\VEN_10DE&CC_0300')
    New-Pnp $root 'PCI Express Root Port' 'System' 'pci' @('PCI\VEN_8086&DEV_460D&SUBSYS_3E1D17AA&REV_02', 'PCI\VEN_8086&DEV_460D&CC_060400') @()
    New-Pnp 'PCI\VEN_10EC&DEV_8168&SUBSYS_3E1D17AA&REV_15\01000000CANARYSERIAL' 'Realtek PCIe GbE Family Controller' 'Net' 'rt640x64' @('PCI\VEN_10EC&DEV_8168&SUBSYS_3E1D17AA&REV_15', 'PCI\VEN_10EC&DEV_8168&CC_020000') @()
    New-Pnp 'PCI\VEN_10EC&DEV_B852&SUBSYS_485217AA&REV_00\00CANARYSERIAL' 'Realtek WiFi 6 PCI-E NIC' 'Net' 'RTWlanE6' @('PCI\VEN_10EC&DEV_B852&SUBSYS_485217AA&REV_00', 'PCI\VEN_10EC&DEV_B852&CC_028000') @()
    New-Pnp 'PCI\VEN_8086&DEV_467F&SUBSYS_00000000&REV_00\3&11583659&0&70' 'Intel RST VMD Controller 467F' 'SCSIAdapter' 'iaStorVD' @('PCI\VEN_8086&DEV_467F&SUBSYS_00000000&REV_00', 'PCI\VEN_8086&DEV_467F&CC_010400') @()
    New-Pnp 'USB\VID_04F2&PID_B7C0\CANARYSERIAL' 'Integrated Camera' 'USB' 'usbccgp' @('USB\VID_04F2&PID_B7C0&REV_0001', 'USB\VID_04F2&PID_B7C0') @()
    New-Pnp 'USB\VID_05AC&PID_12A8\CANARYSERIAL' 'CANARYPHONE of someone' 'WPD' 'WUDFWpdMtp' @('USB\VID_05AC&PID_12A8&REV_1000') @()
    New-Pnp 'BTHENUM\DEV_001122334455\CANARYSERIAL' 'CANARYPHONE headset' 'Bluetooth' '' @('BTHENUM\DEV_001122334455') @()
    New-Pnp 'USBSTOR\DISK&VEN_KINGSTON\CANARYSERIAL' 'CANARYPHONE disk' 'DiskDrive' 'disk' @('USBSTOR\DiskKingston') @()
    New-Pnp $i2c 'I2C HID Device' 'HIDClass' 'hidi2c' @('ACPI\VEN_ELAN&DEV_06FA', 'ACPI\ELAN06FA') @('ACPI\PNP0C50')
    New-Pnp $tp 'HID-compliant touch pad' 'HIDClass' '' @('HID\VEN_ELAN&DEV_06FA&Col02', 'HID_DEVICE_UP:000D_U:0005') @()
    New-Pnp 'HDAUDIO\FUNC_01&VEN_10EC&DEV_0257&SUBSYS_17AA3E1D&REV_1000\4&CANARYSERIAL&0&0001' 'Realtek High Definition Audio' 'MEDIA' 'IntcAzAudAddService' @('HDAUDIO\FUNC_01&VEN_10EC&DEV_0257&SUBSYS_17AA3E1D&REV_1000') @()
    1..16 | ForEach-Object { New-Pnp "ACPI\GENUINEINTEL_-_CPU\_$_" 'Intel CPU' 'Processor' 'intelppm' @('ACPI\GenuineIntel_-_Intel64_Family_6_Model_151') @('ACPI\Processor') }
)

function global:Get-CimInstance {
    [CmdletBinding()] param([string]$Query, [string]$Namespace = 'root\cimv2')
    $null = $global:queries.Add($Query)
    if ($Query -notmatch 'FROM\s+(\w+)') { throw "bad query: $Query" }
    switch ($Matches[1]) {
        'Win32_ComputerSystem' { [pscustomobject]@{ Manufacturer = 'LENOVO'; Model = '83GS'; SystemFamily = 'LOQ 15IAX9'; SystemSKUNumber = 'LENOVO_MT_83GS'; HypervisorPresent = $false; Name = 'CANARYHOST'; UserName = 'CANARYUSER' } }
        'Win32_BIOS' { [pscustomobject]@{ Manufacturer = 'LENOVO'; SMBIOSBIOSVersion = 'NECN40WW'; ReleaseDate = [datetime]'2024-05-06'; SerialNumber = 'CANARYSERIAL' } }
        'Win32_BaseBoard' { [pscustomobject]@{ Product = 'LNVNB161216'; SerialNumber = 'CANARYSERIAL' } }
        'Win32_OperatingSystem' { [pscustomobject]@{ Caption = 'Microsoft Windows 11 Home'; BuildNumber = '26100'; RegisteredUser = 'CANARYUSER'; SerialNumber = 'CANARYSERIAL' } }
        'Win32_Processor' { [pscustomobject]@{ Name = '12th Gen Intel(R) Core(TM) i5-12600HX '; Description = 'Intel64 Family 6 Model 151 Stepping 2'; NumberOfCores = 12; NumberOfLogicalProcessors = 16; L2CacheSize = 9216; L3CacheSize = 18432; VirtualizationFirmwareEnabled = $true; SecondLevelAddressTranslationExtensions = $true; ProcessorId = 'CANARYSERIAL' } }
        'Win32_PhysicalMemory' { 1..2 | ForEach-Object { [pscustomobject]@{ DeviceLocator = "DIMM $_"; Capacity = 12GB; SMBIOSMemoryType = 34; ConfiguredClockSpeed = 4800; SerialNumber = 'CANARYSERIAL' } } }
        'Win32_DeviceGuard' { [pscustomobject]@{ AvailableSecurityProperties = @(1, 2, 3) } }
        'MSFT_PhysicalDisk' { [pscustomobject]@{ FriendlyName = 'SAMSUNG MZAL8512HDLU'; BusType = 8; MediaType = 4; Size = 512110190592; LogicalSectorSize = 512; PhysicalSectorSize = 4096; SerialNumber = 'CANARYSERIAL' } }
        'Win32_VideoController' {
            [pscustomobject]@{ Name = 'Intel(R) UHD Graphics'; PNPDeviceID = $igpu; DriverVersion = '31.0.101'; CurrentHorizontalResolution = 1920; CurrentVerticalResolution = 1080; CurrentRefreshRate = 144 }
            [pscustomobject]@{ Name = 'NVIDIA GeForce RTX 4050 Laptop GPU'; PNPDeviceID = $dgpu; DriverVersion = '32.0.15'; CurrentHorizontalResolution = $null; CurrentVerticalResolution = $null; CurrentRefreshRate = $null }
        }
        'WmiMonitorConnectionParams' {
            [pscustomobject]@{ InstanceName = 'DISPLAY\BOE0B8B\4&CANARYSERIAL&0&UID8388688_0'; VideoOutputTechnology = [uint32]2147483648 }
            [pscustomobject]@{ InstanceName = 'DISPLAY\GSM5B55\5&CANARYSERIAL&0&UID256_0'; VideoOutputTechnology = [uint32]5 }
        }
        'BatteryStaticData' { [pscustomobject]@{ DesignedCapacity = 60000; SerialNumber = 'CANARYSERIAL'; UniqueID = 'CANARYSERIAL' } }
        'BatteryFullChargedCapacity' { [pscustomobject]@{ FullChargedCapacity = 57000 } }
        'Win32_PnPEntity' { if ($global:pnpFails) { throw 'WMI is broken' }; $global:pnp }
        default { throw "unexpected class: $Query" }
    }
}
function global:Get-PnpDeviceProperty {
    [CmdletBinding()] param([string]$InstanceId, [string[]]$KeyName)
    $data = switch -Wildcard ($InstanceId) {
        'DISPLAY\BOE*' { @{ DEVPKEY_Device_Parent = $igpu } }
        'DISPLAY\GSM*' { @{ DEVPKEY_Device_Parent = $dgpu } }
        'HID\ELAN06FA*' { @{ DEVPKEY_Device_Parent = $i2c } }
        'PCI\VEN_10DE*' { @{ DEVPKEY_Device_Parent = $root; DEVPKEY_Device_BusNumber = 1; DEVPKEY_Device_Address = 0 } }
        'PCI\VEN_8086&DEV_4688*' { @{ DEVPKEY_Device_Parent = 'ACPI\PNP0A08\0'; DEVPKEY_Device_BusNumber = 0; DEVPKEY_Device_Address = 0x20000 } }
        default { @{} }
    }
    foreach ($k in $KeyName) { [pscustomobject]@{ InstanceId = $InstanceId; KeyName = $k; Data = $data[$k] } }
}
function global:Get-ItemProperty {
    [CmdletBinding()] param([string]$Path, [string[]]$Name)
    switch -Wildcard ($Path) {
        '*SecureBoot\State' { [pscustomobject]@{ UEFISecureBootEnabled = 1 } }
        '*CentralProcessor\0' { [pscustomobject]@{ 'Update Revision' = [byte[]](0, 0, 0, 0, 0x37, 0, 0, 0) } }
        '*{4d36e968-e325-11ce-bfc1-08002be10318}*' {
            [pscustomobject]@{ MatchingDeviceId = 'pci\ven_8086&dev_4688'; 'HardwareInformation.qwMemorySize' = $null }
            [pscustomobject]@{ MatchingDeviceId = 'pci\ven_10de&dev_28e1&subsys_3e1d17aa'; 'HardwareInformation.qwMemorySize' = [long]6GB }
        }
        default { throw "unexpected registry path: $Path" }
    }
}
function global:powercfg.exe { 'Standby (S0 Low Power Idle) Network Connected'; ''; 'Hibernate' }

# --- Run the real script -----------------------------------------------------
& $script -Laptop B -OutputDirectory $out *> (Join-Path $out 'console.txt')
$files = @(Get-ChildItem $out -Filter '*.json')
Check 'writes exactly one report file, named after the laptop' ($files.Count -eq 1 -and $files[0].Name -eq 'alisio-hwinfo-B.json') ($files.Name -join ',')
$raw = if ($files) { [IO.File]::ReadAllText($files[0].FullName) } else { '{}' }
$console = [IO.File]::ReadAllText((Join-Path $out 'console.txt'))
$r = $raw | ConvertFrom-Json

# --- Privacy and safety ------------------------------------------------------
foreach ($c in $canaries) { Check "report never contains personal data: $c" ($r.laptop -and -not $raw.Contains($c)) }
foreach ($c in $canaries[0, 3]) { Check "console never shows personal data: $c" ($console.Length -gt 0 -and -not $console.Contains($c)) }
$badQuery = @($global:queries | Where-Object { $_ -match 'SELECT\s+\*|Serial|UUID|IdentifyingNumber|MACAddress|UserName|RegisteredUser|ProductKey|UniqueId|ProcessorId' })
Check 'never even queries serials, keys, MACs or user names' ($global:queries.Count -gt 0 -and $badQuery.Count -eq 0) ($badQuery -join '; ')
Check 'skips paired Bluetooth devices and USB storage' ($r.laptop -and $raw -notmatch 'BTHENUM|USBSTOR')

$text = [IO.File]::ReadAllText($script)
Check 'source is pure ASCII (Windows PowerShell 5.1 misreads UTF-8 without BOM)' ($text -notmatch '[^\x00-\x7F]')
$tokens = $null; $errs = $null
$ast = [Management.Automation.Language.Parser]::ParseFile($script, [ref]$tokens, [ref]$errs)
Check 'source parses without errors' ($errs.Count -eq 0) ($errs -join '; ')
$ps7 = @($ast.FindAll({ param($n) $n.GetType().Name -in 'TernaryExpressionAst', 'PipelineChainAst' }, $true)) + @($tokens | Where-Object { $_.Kind -in 'QuestionQuestion', 'QuestionQuestionEquals', 'QuestionDot', 'QuestionLBracket' })
Check 'uses no PowerShell 7 only syntax' ($text.Length -gt 200 -and $ps7.Count -eq 0) ($ps7 -join '; ')

$readOnly = 'Get-CimInstance', 'Get-PnpDeviceProperty', 'Get-ItemProperty', 'powercfg.exe', 'New-Object', 'ConvertTo-Json',
    'ForEach-Object', 'Where-Object', 'Sort-Object', 'Group-Object', 'Select-Object', 'Join-Path', 'Write-Host'
$own = @($ast.FindAll({ param($n) $n -is [Management.Automation.Language.FunctionDefinitionAst] }, $true) | ForEach-Object Name)
$cmds = @($ast.FindAll({ param($n) $n -is [Management.Automation.Language.CommandAst] }, $true))
$foreign = @($cmds | Where-Object { $_.GetCommandName() -and ($_.GetCommandName() -notin ($readOnly + $own)) } | ForEach-Object { $_.GetCommandName() })
Check 'calls only allow-listed read-only commands' ($cmds.Count -gt 0 -and $foreign.Count -eq 0) ($foreign -join ',')
$indirect = @($cmds | Where-Object { -not $_.GetCommandName() } | ForEach-Object { $_.Extent.Text })
Check 'indirect calls only run its own section blocks' ($indirect.Count -eq 1 -and $indirect[0] -eq '& $Body') ($indirect -join ',')
$statics = @($ast.FindAll({ param($n) $n -is [Management.Automation.Language.InvokeMemberExpressionAst] -and $n.Static }, $true) | ForEach-Object { $_.Extent.Text })
$writes = @($statics | Where-Object { $_ -match 'IO\.File|IO\.Directory|Registry|Process|Environment\]::Set' })
Check 'the only write in the whole script is the report file' ($writes.Count -eq 1 -and $writes[0] -match 'WriteAllText') ($writes -join '; ')
$pcfg = @($cmds | Where-Object { $_.GetCommandName() -eq 'powercfg.exe' } | ForEach-Object { $_.Extent.Text })
Check 'powercfg is only ever called to list sleep states' ($pcfg.Count -eq 1 -and $pcfg[0] -eq 'powercfg.exe /a') ($pcfg -join ',')

# --- Content: every fact the spec marks as unconfirmed -----------------------
Check 'identifies the machine' ($r.system.manufacturer -eq 'LENOVO' -and $r.system.family -eq 'LOQ 15IAX9' -and $r.system.biosDate -eq '2024-05-06')
Check 'reports CPU name and family/model/stepping' ($r.cpu.name -eq '12th Gen Intel(R) Core(TM) i5-12600HX' -and $r.cpu.description -match 'Model 151')
Check 'derives 4 P-cores and 8 E-cores from 12 cores / 16 threads' ($r.cpu.performanceCores -eq 4 -and $r.cpu.efficiencyCores -eq 8)
Check 'reports microcode revision' ($r.cpu.microcode -eq '0x37') $r.cpu.microcode
Check 'reports memory modules' (@($r.memory).Count -eq 2 -and @($r.memory)[0].sizeGB -eq 12 -and @($r.memory)[0].type -eq 'DDR5')
Check 'reports firmware security state' ($r.firmware.type -eq 'UEFI' -and $r.firmware.secureBoot -eq $true -and $r.firmware.dmaProtection -eq $true)
Check 'reports disk behind RST/VMD' ($r.storage.vmdPresent -eq $true -and @($r.storage.disks)[0].busType -eq 'RAID' -and @($r.storage.disks)[0].model -match 'SAMSUNG')
$nv = @($r.gpus | Where-Object { $_.id -match 'VEN_10DE' })
Check 'reports NVIDIA PCI id and video memory' ($nv.Count -eq 1 -and $nv[0].id -eq 'PCI\VEN_10DE&DEV_28E1&SUBSYS_3E1D17AA&REV_A1' -and $nv[0].vramMB -eq 6144) $nv[0].vramMB
$int = @($r.displays | Where-Object { $_.connection -eq 'internal' }); $hdmi = @($r.displays | Where-Object { $_.connection -eq 'HDMI' })
Check 'maps the internal panel to the Intel GPU' ($int.Count -eq 1 -and $int[0].gpu -match 'VEN_8086&DEV_4688')
Check 'maps the HDMI output to the NVIDIA GPU' ($hdmi.Count -eq 1 -and $hdmi[0].gpu -match 'VEN_10DE&DEV_28E1')
Check 'classifies wired and Wi-Fi chips' (@($r.network | Where-Object { $_.kind -eq 'ethernet' -and $_.id -match 'DEV_8168' }).Count -eq 1 -and @($r.network | Where-Object { $_.kind -eq 'wifi' -and $_.id -match 'DEV_B852' }).Count -eq 1)
$t = @($r.touchpads)
Check 'finds the touchpad and the bus it hangs from' ($t.Count -eq 1 -and $t[0].parent -eq 'ACPI\ELAN06FA' -and $t[0].parentService -eq 'hidi2c') ($t | ConvertTo-Json -Compress)
$pciNv = @($r.pci | Where-Object { $_.id -match 'VEN_10DE' })
Check 'reports PCI topology' ($pciNv.Count -eq 1 -and $pciNv[0].location -eq '01:00.0' -and $pciNv[0].parent -match 'DEV_460D' -and $pciNv[0].classCode -eq '030000') ($pciNv | ConvertTo-Json -Compress)
Check 'reports USB ids' (@($r.usb | Where-Object { $_.id -match 'VID_04F2&PID_B7C0' -and $_.name -eq 'Integrated Camera' }).Count -eq 1)
Check 'reports a phone by id only, without its name' (@($r.usb | Where-Object { $_.id -match 'VID_05AC' -and -not $_.name }).Count -eq 1)
Check 'reports the audio codec' (@($r.audio | Where-Object { $_.id -match 'VEN_10EC&DEV_0257' }).Count -eq 1)
Check 'collapses identical devices into one entry with a count' (@($r.acpi | Where-Object { $_.count -eq 16 }).Count -eq 1)
Check 'reports battery wear' ($r.battery.designedCapacity -eq 60000 -and $r.battery.fullCapacity -eq 57000)
Check 'reports sleep states' (@($r.sleep) -contains 'Hibernate' -and @($r.sleep).Count -eq 2)
Check 'a failing source is recorded and does not stop the rest' (@($r.errors).Count -eq 1 -and @($r.errors)[0].section -eq 'bitlocker') ($r.errors | ConvertTo-Json -Compress)
Check 'console summary names CPU, Wi-Fi, panel GPU and output file' ($console -match 'i5-12600HX' -and $console -match 'DEV_B852' -and $console -match 'internal' -and $console -match 'alisio-hwinfo-B.json')

& $script -Laptop B -Label hdmi -OutputDirectory $out *> $null
Check 'a label gives a second run its own file' ([IO.File]::Exists((Join-Path $out 'alisio-hwinfo-B-hdmi.json')))

Push-Location $out
$null = [IO.Directory]::CreateDirectory((Join-Path $out 'sub'))
& $script -Laptop C -OutputDirectory 'sub' *> $null
Pop-Location
Check 'a relative output directory is resolved from the current location' ([IO.File]::Exists((Join-Path $out 'sub/alisio-hwinfo-C.json')))

$global:pnpFails = $true
& $script -Laptop A -OutputDirectory $out *> $null
$broken = [IO.File]::ReadAllText((Join-Path $out 'alisio-hwinfo-A.json')) | ConvertFrom-Json
Check 'without a device list, VMD is reported as unknown rather than absent' ($broken.laptop -eq 'A' -and $null -eq $broken.storage.vmdPresent) $broken.storage.vmdPresent

[IO.Directory]::Delete($out, $true)
Write-Host "$($global:passedCount) passed, $($global:failedCount) failed"
exit [int]($global:failedCount -ne 0)
