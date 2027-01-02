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

<#
.SYNOPSIS
    Read-only hardware inventory for the three target laptops.

.DESCRIPTION
    Collects PCI/USB/ACPI identifiers, CPU, GPU, display wiring, storage mode,
    battery and sleep states. It changes nothing: its only write is one JSON
    report. Administrator rights are not needed.

    Privacy: serial numbers, MAC addresses, keys, user names and the computer
    name are never requested from Windows. Device instance paths can embed
    serial numbers, so they are cut down to vendor/device ids. Paired Bluetooth
    devices, USB storage and names of phones or printers are left out.

    Compatible with Windows PowerShell 5.1. Keep this file pure ASCII.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\Get-HardwareInventory.ps1 -Laptop A

.EXAMPLE
    # Second run with a monitor plugged into the HDMI port:
    powershell -ExecutionPolicy Bypass -File .\Get-HardwareInventory.ps1 -Laptop B -Label hdmi
#>
param(
    [Parameter(Mandatory = $true)] [ValidateSet('A', 'B', 'C')] [string]$Laptop,
    [ValidatePattern('^[a-z0-9]{0,12}$')] [string]$Label = '',
    [string]$OutputDirectory = ''
)

$ErrorActionPreference = 'Stop'
# Windows PowerShell 5.1 can leave $PSScriptRoot empty inside param() defaults.
if (-not $OutputDirectory) { $OutputDirectory = $PSScriptRoot }
# .NET resolves relative paths against the process directory, not the shell location.
$OutputDirectory = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
$script:errors = @()

# Runs one data source; a failure is recorded and the rest of the report goes on.
# Only error identifiers are kept: messages could contain paths or user names.
function Invoke-Section([string]$Name, [scriptblock]$Body) {
    try { & $Body }
    catch {
        $script:errors += [ordered]@{ section = $Name; type = $_.Exception.GetType().Name; id = $_.FullyQualifiedErrorId }
    }
}

# Same, for a single value. A section that fails returns "nothing", which Windows
# PowerShell 5.1 writes to JSON as {} instead of null.
function Read-Value([string]$Name, [scriptblock]$Body) {
    $value = Invoke-Section $Name $Body
    if ($null -eq $value) { return $null }
    $value
}

# Every query names its columns, so sensitive ones are never requested.
function Read-Cim([string]$Query, [string]$Namespace = 'root\cimv2') {
    Get-CimInstance -Query $Query -Namespace $Namespace
}

# 'PCI\VEN_8086&DEV_15D7&...\3&11583659&0&FE' -> 'PCI\VEN_8086&DEV_15D7&...'
# The dropped third segment is where serial numbers live.
function Get-ShortId([string]$InstanceId) {
    if (-not $InstanceId) { return $null }
    ($InstanceId -split '\\' | Select-Object -First 2) -join '\'
}

function Get-DeviceProperty([string]$InstanceId, [string[]]$Keys) {
    $values = @{}
    foreach ($p in @(Get-PnpDeviceProperty -InstanceId $InstanceId -KeyName $Keys)) { $values[$p.KeyName] = $p.Data }
    $values
}

function Get-ClassCode($Device) {
    foreach ($id in @($Device.HardwareID) + @($Device.CompatibleID)) {
        if ($id -match '&CC_([0-9A-F]{4,6})') { return $Matches[1] }
    }
}

# Names of these classes come from the driver, not from the owner of the device.
$safeNameClasses = 'USB', 'USBDevice', 'HIDClass', 'Camera', 'Image', 'Bluetooth', 'Net', 'Biometric', 'MEDIA',
    'SmartCardReader', 'Keyboard', 'Mouse', 'Ports', 'SecurityDevices', 'SCSIAdapter', 'System', 'Display',
    'Battery', 'Processor', 'HDC', 'SoftwareDevice', 'AudioProcessingObject'

function ConvertTo-Entry($Device) {
    $entry = [ordered]@{ id = Get-ShortId $Device.PNPDeviceID; name = $null; class = $Device.PNPClass; service = $Device.Service }
    if (@($Device.HardwareID)[0]) { $entry.id = @($Device.HardwareID)[0] }
    if ($safeNameClasses -contains $Device.PNPClass) { $entry.name = $Device.Name }
    if ($Device.ConfigManagerErrorCode) { $entry.problem = $Device.ConfigManagerErrorCode }
    $entry
}

# Identical devices (16 logical CPUs, dozens of ACPI buttons) become one entry.
function Get-Bus([string[]]$Prefixes) {
    $found = @($devices | Where-Object { $Prefixes -contains ($_.PNPDeviceID -split '\\')[0] })
    foreach ($group in @($found | Group-Object { "$(@($_.HardwareID)[0])|$($_.Name)|$($_.Service)" })) {
        $entry = ConvertTo-Entry $group.Group[0]
        $entry['count'] = $group.Count # indexer: dictionaries already have a Count property
        $entry
    }
}

$report = [ordered]@{ schema = 'alisio-hwinfo/1'; laptop = $Laptop; label = $Label }

$report.system = Read-Value 'system' {
    $cs = Read-Cim 'SELECT Manufacturer, Model, SystemFamily, SystemSKUNumber, HypervisorPresent FROM Win32_ComputerSystem'
    $bios = Read-Cim 'SELECT SMBIOSBIOSVersion, ReleaseDate FROM Win32_BIOS'
    $board = Read-Cim 'SELECT Product FROM Win32_BaseBoard'
    $os = Read-Cim 'SELECT Caption, BuildNumber FROM Win32_OperatingSystem'
    $biosDate = $null
    if ($bios.ReleaseDate) { $biosDate = $bios.ReleaseDate.ToString('yyyy-MM-dd') }
    [ordered]@{
        manufacturer = $cs.Manufacturer; model = $cs.Model; family = $cs.SystemFamily; sku = $cs.SystemSKUNumber
        board = $board.Product; biosVersion = $bios.SMBIOSBIOSVersion; biosDate = $biosDate
        windows = $os.Caption; windowsBuild = $os.BuildNumber; hypervisorPresent = $cs.HypervisorPresent
    }
}

$report.cpu = Read-Value 'cpu' {
    $cpu = @(Read-Cim ('SELECT Name, Description, NumberOfCores, NumberOfLogicalProcessors, L2CacheSize, L3CacheSize, ' +
            'VirtualizationFirmwareEnabled, SecondLevelAddressTranslationExtensions FROM Win32_Processor'))[0]
    # Derived, assuming P-cores have 2 threads and E-cores 1: 2P + E = threads, P + E = cores.
    $p = $cpu.NumberOfLogicalProcessors - $cpu.NumberOfCores
    $revision = (Get-ItemProperty -Path 'HKLM:\HARDWARE\DESCRIPTION\System\CentralProcessor\0').'Update Revision'
    $microcode = $null
    if ($revision -and $revision.Length -ge 8) { $microcode = '0x{0:X}' -f [BitConverter]::ToUInt32($revision, 4) }
    [ordered]@{
        name = "$($cpu.Name)".Trim(); description = $cpu.Description; cores = $cpu.NumberOfCores
        threads = $cpu.NumberOfLogicalProcessors; performanceCores = $p; efficiencyCores = $cpu.NumberOfCores - $p
        l2KB = $cpu.L2CacheSize; l3KB = $cpu.L3CacheSize; microcode = $microcode
        virtualizationEnabled = $cpu.VirtualizationFirmwareEnabled; slat = $cpu.SecondLevelAddressTranslationExtensions
    }
}

$memoryTypes = @{ 24 = 'DDR3'; 26 = 'DDR4'; 30 = 'LPDDR4'; 34 = 'DDR5'; 35 = 'LPDDR5' }
$report.memory = @(Invoke-Section 'memory' {
        foreach ($m in @(Read-Cim 'SELECT DeviceLocator, Capacity, SMBIOSMemoryType, ConfiguredClockSpeed FROM Win32_PhysicalMemory')) {
            $type = $memoryTypes[[int]$m.SMBIOSMemoryType]
            if (-not $type) { $type = "code $($m.SMBIOSMemoryType)" }
            [ordered]@{ slot = $m.DeviceLocator; sizeGB = $m.Capacity / 1GB; type = $type; configuredMTs = $m.ConfiguredClockSpeed }
        }
    })

$firmware = [ordered]@{ type = $env:firmware_type; secureBoot = $null; dmaProtection = $null; bitLocker = $null }
$firmware.secureBoot = Read-Value 'secureBoot' {
    (Get-ItemProperty -Path 'HKLM:\SYSTEM\CurrentControlSet\Control\SecureBoot\State').UEFISecureBootEnabled -eq 1
}
$firmware.dmaProtection = Read-Value 'dmaProtection' {
    # AvailableSecurityProperties value 3 = DMA protection (an IOMMU is present and usable).
    $dg = Read-Cim 'SELECT AvailableSecurityProperties FROM Win32_DeviceGuard' 'root\Microsoft\Windows\DeviceGuard'
    @($dg.AvailableSecurityProperties) -contains 3
}
$firmware.bitLocker = Read-Value 'bitlocker' {
    # Shell property: 1 = on, 2 = off, anything else is reported as is. No key material is involved.
    $code = (New-Object -ComObject Shell.Application).NameSpace($env:SystemDrive).Self.ExtendedProperty('System.Volume.BitLockerProtection')
    switch ($code) { 1 { 'on' } 2 { 'off' } default { "code $code" } }
}
$report.firmware = $firmware

$devices = @(Invoke-Section 'pnp' {
        Read-Cim ('SELECT PNPDeviceID, Name, PNPClass, Service, HardwareID, CompatibleID, ConfigManagerErrorCode ' +
            'FROM Win32_PnPEntity WHERE Present = TRUE')
    })

$busTypes = @{ 3 = 'ATA'; 7 = 'USB'; 8 = 'RAID'; 11 = 'SATA'; 12 = 'SD'; 17 = 'NVMe' }
$storage = [ordered]@{ vmdPresent = $null; disks = @() }
# Intel VMD hides NVMe drives from normal PCI enumeration; it needs its own driver support.
if ($devices.Count) {
    $storage.vmdPresent = @($devices | Where-Object { $_.Service -eq 'iaStorVD' -or $_.PNPDeviceID -match '^PCI\\VEN_8086&DEV_(9A0B|467F|A77F|7D0B|AD0B)&' }).Count -gt 0
}
$storage.disks = @(Invoke-Section 'disks' {
        $query = 'SELECT FriendlyName, BusType, MediaType, Size, LogicalSectorSize, PhysicalSectorSize FROM MSFT_PhysicalDisk'
        foreach ($d in @(Read-Cim $query 'root\Microsoft\Windows\Storage')) {
            $bus = $busTypes[[int]$d.BusType]
            if (-not $bus) { $bus = "code $($d.BusType)" }
            [ordered]@{ model = $d.FriendlyName; busType = $bus; sizeGB = [math]::Round($d.Size / 1GB); logicalSector = $d.LogicalSectorSize; physicalSector = $d.PhysicalSectorSize }
        }
    })
$report.storage = $storage

$vram = @(Invoke-Section 'videoMemory' {
        Get-ItemProperty -Path 'HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}\0*' -ErrorAction SilentlyContinue
    })
$report.gpus = @(Invoke-Section 'gpus' {
        $query = 'SELECT Name, PNPDeviceID, DriverVersion, CurrentHorizontalResolution, CurrentVerticalResolution, CurrentRefreshRate FROM Win32_VideoController'
        foreach ($g in @(Read-Cim $query)) {
            $id = Get-ShortId $g.PNPDeviceID
            $gpu = [ordered]@{ id = $id; name = $g.Name; driver = $g.DriverVersion; vramMB = $null; mode = $null }
            foreach ($key in $vram) {
                if ($key.MatchingDeviceId -and $key.'HardwareInformation.qwMemorySize' -and
                    $id.ToLowerInvariant().StartsWith("$($key.MatchingDeviceId)".ToLowerInvariant())) {
                    $gpu.vramMB = $key.'HardwareInformation.qwMemorySize' / 1MB
                }
            }
            if ($g.CurrentHorizontalResolution) { $gpu.mode = "$($g.CurrentHorizontalResolution)x$($g.CurrentVerticalResolution)@$($g.CurrentRefreshRate)" }
            $gpu
        }
    })

# D3DKMDT_VIDEO_OUTPUT_TECHNOLOGY values. 2147483648 (0x80000000) is "internal".
$connections = @{ [long]0 = 'VGA'; [long]4 = 'DVI'; [long]5 = 'HDMI'; [long]6 = 'internal'; [long]10 = 'DisplayPort'; [long]11 = 'internal'
    [long]13 = 'internal'; [long]15 = 'Miracast'; [long]2147483648 = 'internal'
}
$report.displays = @(Invoke-Section 'displays' {
        foreach ($m in @(Read-Cim 'SELECT InstanceName, VideoOutputTechnology FROM WmiMonitorConnectionParams' 'root\wmi')) {
            $instance = $m.InstanceName -replace '_\d+$', ''
            $code = [long]$m.VideoOutputTechnology
            $connection = $connections[$code]
            if (-not $connection) { $connection = "code $code" }
            # The parent of a monitor device is the GPU that drives it.
            $parent = (Get-DeviceProperty $instance @('DEVPKEY_Device_Parent'))['DEVPKEY_Device_Parent']
            [ordered]@{ id = Get-ShortId $instance; connection = $connection; gpu = Get-ShortId $parent }
        }
    })

$report.network = @(Invoke-Section 'network' {
        foreach ($d in @($devices | Where-Object { $_.PNPDeviceID -like 'PCI\*' -and "$(Get-ClassCode $_)" -match '^02' })) {
            $kind = 'other'
            if ((Get-ClassCode $d) -match '^0200') { $kind = 'ethernet' }
            if ((Get-ClassCode $d) -match '^0280') { $kind = 'wifi' }
            $entry = ConvertTo-Entry $d
            $entry.kind = $kind
            $entry
        }
    })

$report.touchpads = @(Invoke-Section 'touchpads' {
        # HID usage page 0x0D (digitizer), usage 0x05 (touch pad).
        foreach ($d in @($devices | Where-Object { (@($_.HardwareID) + @($_.CompatibleID)) -contains 'HID_DEVICE_UP:000D_U:0005' })) {
            $parent = (Get-DeviceProperty $d.PNPDeviceID @('DEVPKEY_Device_Parent'))['DEVPKEY_Device_Parent']
            $parentDevice = @($devices | Where-Object { $_.PNPDeviceID -eq $parent })[0]
            [ordered]@{ id = @($d.HardwareID)[0]; parent = Get-ShortId $parent; parentService = $parentDevice.Service }
        }
    })

$report.battery = [ordered]@{
    designedCapacity = Read-Value 'batteryDesign' { @(Read-Cim 'SELECT DesignedCapacity FROM BatteryStaticData' 'root\wmi')[0].DesignedCapacity }
    fullCapacity     = Read-Value 'batteryFull' { @(Read-Cim 'SELECT FullChargedCapacity FROM BatteryFullChargedCapacity' 'root\wmi')[0].FullChargedCapacity }
}
$report.sleep = @(Invoke-Section 'sleep' { powercfg.exe /a | ForEach-Object { "$_".Trim() } | Where-Object { $_ } })

$report.pci = @(Invoke-Section 'pci' {
        $keys = 'DEVPKEY_Device_BusNumber', 'DEVPKEY_Device_Address', 'DEVPKEY_Device_Parent'
        foreach ($d in @($devices | Where-Object { $_.PNPDeviceID -like 'PCI\*' })) {
            $entry = ConvertTo-Entry $d
            $entry.classCode = Get-ClassCode $d
            $property = Get-DeviceProperty $d.PNPDeviceID $keys
            $entry.location = $null
            if ($null -ne $property[$keys[0]] -and $null -ne $property[$keys[1]]) {
                # DEVPKEY_Device_Address on PCI: device number in the high word, function in the low word.
                $address = [long]$property[$keys[1]]
                $entry.location = '{0:x2}:{1:x2}.{2}' -f [int]$property[$keys[0]], [int](($address -shr 16) -band 0xFFFF), [int]($address -band 0xFFFF)
            }
            $entry.parent = Get-ShortId $property[$keys[2]]
            $entry
        }
    })
$report.usb = @(Invoke-Section 'usb' { Get-Bus 'USB' })
$report.audio = @(Invoke-Section 'audio' { Get-Bus 'HDAUDIO', 'INTELAUDIO', 'SOUNDWIRE' })
$report.acpi = @(Invoke-Section 'acpi' { Get-Bus 'ACPI' })
$report.errors = @($script:errors)

$fileName = "alisio-hwinfo-$Laptop"
if ($Label) { $fileName += "-$Label" }
$fileName += '.json'
[IO.File]::WriteAllText((Join-Path $OutputDirectory $fileName), ($report | ConvertTo-Json -Depth 6))

Write-Host ''
Write-Host "Equipo ${Laptop}: $($report.system.manufacturer) $($report.system.family) ($($report.system.model))"
Write-Host "  CPU       $($report.cpu.name) - $($report.cpu.performanceCores) P + $($report.cpu.efficiencyCores) E, $($report.cpu.threads) hilos"
foreach ($g in $report.gpus) { Write-Host "  Grafica   $($g.name) [$($g.id)] $($g.vramMB) MB" }
foreach ($d in $report.displays) { Write-Host "  Pantalla  $($d.connection) -> $($d.gpu)" }
foreach ($n in $report.network) { Write-Host "  Red       $($n.kind): $($n.name) [$($n.id)]" }
foreach ($d in $report.storage.disks) { Write-Host "  Disco     $($d.model), $($d.sizeGB) GB, $($d.busType), VMD: $($report.storage.vmdPresent)" }
Write-Host "  Arranque  Secure Boot: $($firmware.secureBoot), BitLocker: $($firmware.bitLocker)"
if ($script:errors.Count) { Write-Host "  Sin dato  $(($script:errors | ForEach-Object { $_.section }) -join ', ')" }
Write-Host ''
Write-Host "Informe guardado: $fileName (junto al script). Puedes abrirlo con el Bloc de notas antes de enviarlo."
