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

# Dependencias

## En el sistema

**Capa 2 (proyectos portados): ninguna todavía. Capa 3 (firmware binario): ninguna todavía.**

El cargador y el kernel solo enlazan `core`, la biblioteca base de Rust (MIT o Apache-2.0).

Cada elemento que entre se anota aquí con para qué sirve, versión, licencia, tamaño y por qué no lo hacemos nosotros.
Los proyectos permitidos están en `docs/SPEC.md`, sección 3. Lo que esos proyectos arrastren (por ejemplo, OpenSSL con
Node.js, o la biblioteca de C de Linux) también está permitido, siempre fuera del kernel y anotado aquí. Cualquier otra
dependencia necesita permiso previo.

## Solo para desarrollar

No forman parte del sistema ni se distribuyen con él.

| Herramienta | Para qué | Licencia |
|---|---|---|
| Rust 1.100.1 | Compilar | MIT o Apache-2.0 |
| QEMU | Máquina virtual de pruebas | GPL-2.0 |
| OVMF (EDK II) | Firmware UEFI de esa máquina | BSD-2-Clause-Patent |
| dosfstools, mtools | Comprobar nuestro FAT32 con un programa independiente | GPL-3.0 |
| gdisk | Comprobar nuestra tabla de particiones | GPL-2.0 |
| PowerShell 7 | Probar el script de inventario | MIT |
| actions/checkout | Descargar el código en GitHub Actions | MIT |
