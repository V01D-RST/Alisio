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

# 0001. Kernel híbrido, con los drivers fuera por defecto

Aceptada el 2026-12-28.

## Opciones

| Opción | A favor | En contra |
|---|---|---|
| Monolítico | Menos coste por operación | Un fallo de un driver tumba todo |
| Micronúcleo puro | Aislamiento máximo | También saca la caché de archivos y la memoria: más coste en el HP |
| **Híbrido** | Fallos de drivers contenidos, rutas críticas dentro | Exige disciplina para no ir metiendo cosas en el kernel |

## Decisión

- **Dentro del kernel:** memoria, planificador, IPC, permisos, interrupciones, IOMMU y caché de páginas.
- **Fuera, en procesos aislados con IOMMU:** NVMe, USB, red, audio, gráficos, ACPI y sistemas de archivos.
- Cada driver tiene un solo modo. No habrá versiones "dentro" y "fuera" del mismo driver.

## Motivo

La primera prioridad es no perder datos y la segunda, la estabilidad. En el HP cada cambio al kernel cuesta más por la
mitigación de Meltdown, así que la caché de páginas se queda dentro y los drivers trabajan con anillos (0003).

## Qué nos haría cambiar de idea

Que en el HP un driver externo cueste más de un 10 % de CPU adicional en una carga real. En ese caso entra ese
driver, con su propio ADR y la medición.
