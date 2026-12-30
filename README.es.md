# HulTV — Reproductor IPTV para Apple TV y Android TV

[English](README.md) | [简体中文](README.zh-CN.md) | [日本語](README.ja.md) | **Español**

**HulTV** (`v1.0.62`) es un reproductor IPTV limpio y sin anuncios diseñado para **Apple TV (tvOS)** y **Android TV**. Ambas plataformas se publican juntas en este repositorio (no se publica una versión de 32 bits por separado).

> **Licencia y aviso legal**  
> - **Aplicación HulTV**: Distribuida bajo la **[Licencia PolyForm Noncommercial 1.0.0](LICENSE)** — gratuita para uso personal, aprendizaje y distribución no comercial. **El uso comercial está estrictamente prohibido.**  
> - **TVEngine (motor de reproducción)**: Publicado por separado bajo la **[Licencia MIT](Vendor/TVEngine/README.es.md)**, que **permite el uso comercial**.  
> - **Descargo de responsabilidad**: HulTV es estrictamente un reproductor multimedia local y una herramienta de subtítulos. **No** proporciona, incluye, aloja ni respalda canales de televisión en directo, listas de reproducción ni contenido audiovisual.

[Compilar desde el código fuente](BUILD.md)

---

## Funciones principales

### 1. Reproducción en directo fluida y estable
- **Selección inteligente de señal**: Cuando un canal tiene varias fuentes, elige automáticamente la más rápida y estable, y permite cambiar de señal o modo de reproducción al instante desde la barra de reproducción.
- **Recuperación suave ante cortes**: Se recupera de forma fluida ante breves fluctuaciones de red o cambios de emisión. Las pausas cortas difuminan suavemente la imagen con un indicador discreto en la esquina en lugar de interrumpirte con una pantalla completa de carga.
- **Diseñado para el mando a distancia**: Consulta el canal actual, el programa en emisión y el siguiente, las pistas de audio/subtítulos y el estado de reproducción cómodamente desde el sofá.

### 2. Listas múltiples y organización personalizada de canales
- **Importación flexible**: Añade listas mediante enlace de suscripción, sube archivos locales desde tu teléfono escaneando un código QR o inicia sesión con cuentas Xtream Codes.
- **Fusión automática de canales duplicados**: Agrupa los canales repetidos de distintas listas en un solo canal con varias líneas alternativas.
- **Menús personalizados de 2 o 3 niveles**: Organiza los canales a tu gusto (por ejemplo, región, categoría y cadena) mediante reglas personalizables.
- **Creación de menús con ayuda de IA**: Exporta solo los nombres de tus canales al teléfono mediante código QR (sin incluir nunca direcciones de transmisión ni enlaces de suscripción), junto con una plantilla de instrucciones en tu idioma para que cualquier IA genere tu menú personalizado de 2 o 3 niveles listo para importar.

### 3. Guía de programación (EPG) y agenda personal
- **Guía de TV completa**: Consulta qué se emite ahora y qué viene después desde guías independientes o asociadas a tu lista.
- **Destacados y programas seguidos**: Agrupa automáticamente deportes en directo, noticias y documentales, y te permite seguir tus programas o palabras clave favoritas en tu agenda personal.

### 4. Subtítulos en tiempo real y traducción en directo
- **Subtítulos automáticos por voz**: Genera subtítulos sincronizados en directo para canales sin subtítulos integrados, usando modelos sin conexión en el propio televisor, un ordenador de tu red doméstica o servicios en la nube.
- **Gestión flexible de modelos**: Descarga solo los modelos sin conexión que necesites, oculta los que no utilices para mantener el menú limpio, libera espacio cuando quieras o añade modelos personalizados.
- **Traducción en directo**: Traduce los subtítulos en tiempo real a tu idioma — sin conexión, mediante tu red doméstica o con servicios en la nube — manteniéndolos sincronizados con la emisión.
- **Lectura de subtítulos en pantalla y traducción rápida**: Reconoce subtítulos incrustados en el vídeo y traduce el contenido en pantalla con un solo clic.

### 5. Experiencia nativa de TV e interfaz en 9 idiomas
- **9 idiomas completos**: Interfaz completa en `English`, `简体中文`, `繁體中文`, `日本語`, `한국어`, `Deutsch`, `Español`, `Français` e `Italiano` en Apple TV, Android TV y todas las páginas auxiliares para el teléfono.
- **Navegación adaptable y gestión sencilla**: Elige entre vista automática, 1, 2 o 3 columnas de canales, activa el Modo Minimalista con un clic, configura fácilmente desde el teléfono y haz copias de seguridad o restauraciones en tu red local.

---

## Dispositivos mínimos compatibles

Tanto **Apple TV** como **Android TV** se publican juntos en este repositorio (no se publica una edición independiente solo para 32 bits).

### Apple TV (tvOS)

| Nivel de experiencia | Dispositivo y sistema mínimos | Qué puedes usar |
| :--- | :--- | :--- |
| **Básico (TV en directo + IA en la nube / red local)** | **Apple TV HD** o **Apple TV 4K**, **tvOS 18.0+** | TV en directo completa, guía EPG, reglas de canales y programas, subtítulos del canal, subtítulos por voz y traducción en la nube o red doméstica |
| **Recomendado (IA local sin conexión)** | **Apple TV 4K (4 GB de RAM)**, **tvOS 18.0+** | Todo lo anterior + subtítulos por voz sin conexión, traducción sin conexión y lectura de subtítulos en pantalla |
| **Avanzado (IA local de alta precisión)** | **Apple TV 4K (8 GB de RAM)**, **tvOS 18.0+** | Todo lo anterior + modelos locales de mayor precisión funcionando junto con traducción sin conexión |

### Android TV / TV Box

| Nivel de experiencia | Dispositivo y sistema mínimos | Qué puedes usar |
| :--- | :--- | :--- |
| **Estándar 64 bits (Recomendado)** | **Android 5.0+**, **64 bits**, **2 GB+ de RAM** *(Android 7.0+ para lectura de subtítulos en pantalla)* | TV en directo completa, guía EPG, reglas, subtítulos y subtítulos/traducción en la nube o red local; se recomiendan **4 GB+ de RAM** para subtítulos y traducción sin conexión (**6–8 GB+ de RAM** para los modelos más grandes) |
| **Equipos básicos / antiguos** | **Android 5.0+**, **1–2 GB de RAM** | TV en directo completa, guía EPG, reglas de canales, subtítulos del canal, además de **subtítulos por voz y traducción en la nube o red doméstica** (sin modelos locales) |

---

## Licencia

- **Aplicación HulTV**: [Licencia PolyForm Noncommercial 1.0.0](LICENSE) (**Solo uso no comercial**).
- **Motor de reproducción TVEngine**: [Licencia MIT](Vendor/TVEngine/LICENSE) (**Uso comercial permitido**).
- **Avisos de terceros**: [Licenses/THIRD-PARTY-NOTICES.txt](Licenses/THIRD-PARTY-NOTICES.txt).
