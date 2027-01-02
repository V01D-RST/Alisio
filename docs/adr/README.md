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

# Decisiones de arquitectura

| N.º | Decisión | Estado |
|---|---|---|
| [0001](0001-kernel-hibrido.md) | Kernel híbrido, con los drivers fuera por defecto | Aceptada |
| [0002](0002-linux-como-base.md) | La personalidad Linux es la base común de la compatibilidad | Aceptada |
| [0003](0003-objetos-y-anillos.md) | Objetos con permisos, canales y anillos | Aceptada |
| [0004](0004-arranque-y-diagnostico.md) | Arranque propio, diagnóstico sin puerto serie y discos protegidos | Aceptada |
| [0005](0005-rust-y-pruebas.md) | Rust estable, cero dependencias y pruebas fuera de QEMU | Aceptada |
| [0006](0006-planificador.md) | Una sola cola de hilos, reparto por tiempo usado y elección de núcleo | La cola, sustituida por la 0010; el resto, aceptado |
| [0007](0007-interfaz-nativa.md) | Interfaz nativa: objetos, una sola espera y modo restringido | Aceptada |
| [0008](0008-modo-restringido-y-copia.md) | Cómo se hacen el modo restringido y la copia de un espacio | Aceptada |
| [0009](0009-candados-de-las-esperas.md) | Un candado para cada cosa que se espera | Aceptada |
| [0010](0010-cola-por-cpu.md) | Una cola de hilos en cada CPU | Aceptada |
| [0011](0011-registro-en-pantalla.md) | El registro sale también en la pantalla, como códigos QR | Aceptada |
| [0012](0012-grupos.md) | Grupos: cuánto puede gastar un programa y cómo se cierra todo junto | Aceptada |
| [0013](0013-servicios.md) | Servicios: puertas que se dan al nacer, conexiones y anillos | Aceptada |
| [0014](0014-drivers.md) | Drivers: qué recibe cada uno, IOMMU y quién puede escribir en un disco | Aceptada |
| [0015](0015-archivos.md) | Archivos: carpetas que se dan, mayúsculas, caché y qué se garantiza | Aceptada |
| [0016](0016-consola-y-teclado.md) | Consola y teclado: quién convierte teclas en texto y quién dibuja | Aceptada |
| [0017](0017-interprete-de-ordenes.md) | Intérprete de órdenes: quién arranca, quién termina y quién reinicia | Aceptada |
| [0018](0018-usb.md) | USB: quién maneja cada parte y qué puede pedir un driver | Aceptada |
| [0019](0019-almacenamiento.md) | Almacenamiento USB: quién puede escribir y cómo se guarda el registro | Aceptada |

Cada una recoge opciones, elección, motivo y qué nos haría cambiar de idea. Una decisión no se borra: se marca
como sustituida y se enlaza la nueva.
