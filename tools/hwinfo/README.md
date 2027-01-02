<!--
Copyright 2027 V01D-RST

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

    http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
-->

# Inventario de hardware

`Get-HardwareInventory.ps1` confirma los datos de los tres portátiles. No cambia nada en el equipo: lo único
que escribe es su informe. No necesita permisos de administrador y no recoge números de serie, claves,
direcciones MAC, nombres de usuario ni el nombre del equipo.

**Estado:** cada cambio se prueba con datos simulados y en un Windows real de GitHub, con PowerShell 5.1. Es una máquina
virtual, sin batería, panel táctil ni NVIDIA: esas partes siguen sin probar en hardware real.

## Cómo usarlo

1. Desconecta móviles, pendrives, impresoras y otros aparatos USB.
2. Guarda `Get-HardwareInventory.ps1` en una carpeta, por ejemplo Descargas.
3. Abre PowerShell en esa carpeta y ejecuta la línea de cada portátil:

   ```powershell
   powershell -ExecutionPolicy Bypass -File .\Get-HardwareInventory.ps1 -Laptop A   # HP
   powershell -ExecutionPolicy Bypass -File .\Get-HardwareInventory.ps1 -Laptop B   # Lenovo
   powershell -ExecutionPolicy Bypass -File .\Get-HardwareInventory.ps1 -Laptop C   # MSI
   ```

   `-ExecutionPolicy Bypass` solo afecta a esa ejecución; no cambia la configuración de Windows.
4. Aparece un resumen en pantalla y un archivo `alisio-hwinfo-A.json` (o B, o C) junto al script. Ábrelo con el
   Bloc de notas si quieres revisarlo y envíamelo.

## Solo en el Lenovo y el MSI, si tienes un monitor externo

Sirve para saber qué gráfica alimenta cada salida. Conecta el monitor y repite, una vez por conector:

```powershell
powershell -ExecutionPolicy Bypass -File .\Get-HardwareInventory.ps1 -Laptop B -Label hdmi
powershell -ExecutionPolicy Bypass -File .\Get-HardwareInventory.ps1 -Laptop B -Label usbc
```

El script no puede detectar por sí solo si hay conmutador (MUX). Mira si Lenovo Vantage o MSI Center ofrecen
un modo "solo gráfica dedicada" y dime si aparece. **No lo cambies.**

## Pruebas

```sh
pwsh -NoProfile -File tools/hwinfo/tests/Test-HardwareInventory.ps1
```
