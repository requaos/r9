# Third-party licenses

This file carries the licences and notices of the third-party code that r9
builds into its binaries and images.  **Any release binary or image that
contains these components must ship this file**, staged beside the image by
the release step (13-08/13-09 carry the image half).  It is a repository
root file so a staging step can find it without reading the planning tree.

## Components

| Component | Version | Licence | Source | NOTICE in the published package |
|---|---|---|---|---|
| `structured-zstd` | 0.4.4 | Apache-2.0 | https://crates.io/crates/structured-zstd/0.4.4 (checksum `5541de742174ab5d5309a27acc720e231c4194ebb4a83e3671aaeb8736caad06`) | **none** — the published 0.4.4 package contains `LICENSE` but no `NOTICE`, `NOTICE.md` or any file whose name contains "notice" |
| `mali_csffw.bin` (Arm Mali CSF firmware, arch10.8) | arch10.8 | Proprietary Arm Mali Firmware EULA (`LICENCE.mali_csffw`; `firmware/mali/LICENCE.mali_csffw`) | https://git.kernel.org/pub/scm/linux/kernel/git/firmware/linux-firmware.git/plain/arm/mali/arch10.8/mali_csffw.bin (SHA-256 `a27847ea11f8efb3136340c3ba8aab413ae25145eeb4a7f64ff5edd829a2405b`, 282624 bytes) | **external pinned fetch** — not committed; the Nix package installs the EULA at `$out/share/licenses/mali_csffw/LICENCE.mali_csffw`. No bundled `libmali` or `librknnrt` |
| `spacemit-uboot-2022.10` (Orange Pi RV2 FSBL, `bootinfo_sd.bin`, `u-boot.itb`, env) | `3b5dc97b7e4909fe434405d222353553b2124b6a` (`k1-bl-v2.2.y`) | GPL-2.0-or-later (`firmware/rv2/LICENCE.uboot-GPL-2.0`, `firmware/rv2/NOTICE.uboot-Licenses-README`) | https://github.com/spacemit-com/uboot-2022.10/archive/3b5dc97b7e4909fe434405d222353553b2124b6a.tar.gz (SHA-256 `73721a9713bdbc7b06a9161520accfddae6c299aa83f1ad46221ce352a6a6592`) | **external pinned fetch** — not committed; `nix/firmware/orangepi-rv2.nix` builds and installs the license at `$out/share/licenses/spacemit-uboot/` |
| SpacemiT OpenSBI for K1 (`fw_dynamic.bin`, `fw_dynamic.itb`) | `fe3b1fbb9a216d23a70988ee516ee60771417a7e` (`k1-bl-v2.2.y`) | BSD-2-Clause (`firmware/rv2/LICENCE.opensbi-BSD-2-Clause`) | https://github.com/spacemit-com/opensbi/archive/fe3b1fbb9a216d23a70988ee516ee60771417a7e.tar.gz (SHA-256 `c84da81083b98261f8064ff576f70393417672d813f52dc999d9bf25c4d163b7`) | **external pinned fetch** — not committed; `nix/firmware/orangepi-rv2.nix` installs the license at `$out/share/licenses/spacemit-opensbi/COPYING.BSD` |
| Mainline Linux K1/RV2 DTS sources (`k1-orangepi-rv2.dts`, `k1.dtsi`, etc.) | Linux commit `19ccdec18fd37b0d8444f1eccf231f2e344450a2` | GPL-2.0 OR MIT (file SPDX headers) | Eight raw files fetched by content hash in `nix/firmware/orangepi-rv2.nix`; local patch `nix/firmware/k1-orangepi-rv2-r9.patch` adds RV2 memory banks and OpenSBI reserved-memory | Built DTB only; no Linux kernel source is packaged |
| `SmolLM3-3B-GGUF` Q8_0 model artifact (`SmolLM3-Q8_0.gguf`) | revision `4965cb60b150737b68a0408c36aeefb65078f894` | Apache-2.0 | https://huggingface.co/ggml-org/SmolLM3-3B-GGUF (SHA-256 `8aa8cc74656137174a1988d993b00828e65a86fd68773412b632a75aa1373248`, 3,275,574,624 bytes) | **not bundled** — not committed, not included in any image, and never in the Nix store or a binary cache; the board-only manifest `nix/models/smollm3-q8_0.manifest.json` and installer `nix/models/install-smollm3.sh` (also `packages.<system>.r9-install-smollm3`) verify exact size/SHA-256 and atomically install only on an Orange Pi 5 Pro at `/var/lib/r9-infer/models/SmolLM3-Q8_0.gguf` with a metadata sidecar. No model conversion and no proprietary runtime |

The crate's licence metadata, quoted verbatim from the packaged `Cargo.toml`:

```toml
license = "Apache-2.0"
```

**The NOTICE record (2026-12-12).** The published `structured-zstd 0.4.4`
package was fetched from `static.crates.io` and searched (`find . -iname
"*notice*"`); it has no NOTICE file.  Its `README.md` says the project keeps
ruzstd's MIT notice in a `NOTICE` **in the upstream repository**, which the
packaged crate does not include.  This file records the package's contents
as published; it does not invent a NOTICE.  If the owner wants the upstream
NOTICE reproduced, it must be fetched from the tagged source and added as
its own entry — that is a separate word, not a silent reconstruction.

## Arm Mali CSF firmware `mali_csffw.bin` — Arm Mali Firmware EULA

Pinned by `nix/firmware/mali-csffw.nix` and exposed as
`packages.<system>.mali-csffw` in `flake.nix` as an external fetch; the
binary is not committed to this repository.  Upstream path
`arm/mali/arch10.8/mali_csffw.bin` from linux-firmware, 282624 bytes,
SHA-256 `a27847ea11f8efb3136340c3ba8aab413ae25145eeb4a7f64ff5edd829a2405b`
(`firmware/mali/mali_csffw.sha256`, verified by `fetchurl`).  Panthor, the
mainline Mali-G610 kernel driver, requires this firmware to initialize the
Command Stream Frontend.  It is proprietary Arm firmware under the Arm Mali
Firmware End User Licence Agreement; the verbatim EULA is committed at
`firmware/mali/LICENCE.mali_csffw` (SHA-256
`ebedc86d1767186a66dcb59ce8dcb97c5fd9ac10de2adaacad226714e4712f6d`,
9690 bytes) and installed by the package at
`$out/share/licenses/mali_csffw/LICENCE.mali_csffw`.  The package contains no bundled `libmali` or `librknnrt`.

The EULA below is reproduced verbatim from `firmware/mali/LICENCE.mali_csffw`
(linux-firmware tag `20241210`, `LICENCE.mali_csffw`):

```text
Copyright 2023 Arm Ltd.

END USER LICENCE AGREEMENT FOR THE MALI FIRMWARE

THIS END USER LICENCE AGREEMENT (“LICENCE”) IS A LEGAL AGREEMENT BETWEEN YOU
(EITHER A SINGLE INDIVIDUAL, OR SINGLE LEGAL ENTITY) AND ARM LIMITED ("ARM")
FOR THE USE OF THE SOFTWARE ACCOMPANYING THIS LICENCE. ARM IS ONLY WILLING
TO LICENSE THE SOFTWARE TO YOU ON CONDITION THAT YOU ACCEPT ALL OF THE TERMS
IN THIS LICENCE. BY INSTALLING OR OTHERWISE USING OR COPYING THE SOFTWARE YOU
INDICATE THAT YOU AGREE TO BE BOUND BY ALL OF THE TERMS OF THIS LICENCE.
IF YOU DO NOT AGREE TO THE TERMS OF THIS LICENCE, ARM IS UNWILLING TO LICENSE
THE SOFTWARE TO YOU AND YOU MAY NOT INSTALL, USE OR COPY THE SOFTWARE, AND
YOU SHOULD PROMPTLY RETURN THE SOFTWARE TO YOUR SUPPLIER.

“Applications” means applications for use solely in conjunction with Mali-based
products manufactured under licence from ARM.

“Output” means data resulting from your use of the Software and all direct
and indirect derivatives thereof.

“Software” means any software, firmware and data accompanying this Licence,
any printed, electronic or online documentation supplied with it under the
terms of this Licence.


1. LICENCE GRANTS TO YOU.
1.1 ARM hereby grants to you, subject to the terms and conditions of this
Licence, a non-exclusive, non-transferable, revocable, worldwide licence to:

    (i)   Use the Software for the purposes of installation;
    (ii)  use and copy the Software or certain components or optional
          functionality in the Software, as applicable, solely for the
	  purposes of running, designing or developing Applications; and
    (iii) subject to Clause 1.2, distribute the whole of the Software
          either standalone and/or as incorporated into, Applications.

1.2 If you choose to redistribute the whole or any part of the Software
pursuant to the licences granted in Clause 1.1(iii), you agree:

(i)   not to use ARM’s or any of its licensors names, logos or trademarks
      to market Applications;
(ii)  to retain any and all copyright notices and other notices (whether
      ARM’s or its licensor’s) which are included with the Software; and
(iii) include a copy of this Licence with such redistribution.


2. RESTRICTIONS ON USE OF THE SOFTWARE.

COPYRIGHT AND RESERVATION OF RIGHTS: The Software is owned by ARM or its
licensors and is protected by copyright and other intellectual property laws
and international treaties. The Software is licensed not sold. You acquire
no rights to the Software other than as expressly provided by this Licence.
You shall not remove from the Software any copyright notice or other notice
and shall ensure that any such notice is reproduced in any copies of the
whole or any part of the Software made by you or other permitted users.

REVERSE ENGINEERING: Except to the extent that such activity is permitted
by applicable law you shall not reverse engineer, decompile or disassemble
any of the Software. If the Software was provided to you in Europe you shall
not reverse engineer, decompile or disassemble any of the Software for the
purposes of error correction.

RESTRICTED USE
You agree that you shall not use the Software or the Output other than pursuant
to and in accordance with the exercise of any of the licences granted under
this Licence. Without limiting the generality of the foregoing, you shall not
use the Software or any Output: (a) for determining if any features, functions
or processes provided by the Software are covered by any patents or patent
applications owned by you or a third party; or (b)  for developing technology,
applications or products which avoid any of ARM’s intellectual property in the
Software licensed hereunder; or (c) as a reference for modifying existing patents
or patent applications or creating any continuation, continuation in part, or
extension of existing patents or patent applications.


3. SUPPORT.
ARM is not under an obligation to provide support, but it may do so at its own
discretion, and if it does, it will only be in respect of the Software as delivered.


4. NO WARRANTIES.
YOU AGREE THAT THE SOFTWARE IS LICENSED “AS IS”, AND THAT ARM EXPRESSLY
DISCLAIMS ALL REPRESENTATIONS, WARRANTIES, CONDITIONS OR OTHER TERMS,
EXPRESS OR IMPLIED OR STATUTORY, INCLUDING WITHOUT LIMITATION THE
IMPLIED WARRANTIES OF NON-INFRINGEMENT, SATISFACTORY QUALITY, AND
FITNESS FOR A PARTICULAR PURPOSE.

YOU EXPRESSLY ASSUME ALL LIABILITIES AND RISKS, FOR USE OR OPERATION OF
APPLICATIONS, INCLUDING WITHOUT LIMITATION, APPLICATIONS DESIGNED OR
INTENDED FOR MISSION CRITICAL APPLICATIONS, SUCH AS PACEMAKERS, WEAPONRY,
AIRCRAFT NAVIGATION, FACTORY CONTROL SYSTEMS, ETC. SHOULD THE SOFTWARE
PROVE DEFECTIVE, YOU ASSUME THE ENTIRE COST OF ALL NECESSARY SERVICING,
REPAIR OR CORRECTION.


5. LIMITATION OF LIABILITY.
TO THE MAXIMUM EXTENT PERMITTED BY APPLICABLE LAW, IN NO EVENT SHALL ARM
BE LIABLE FOR ANY INDIRECT, SPECIAL, INCIDENTAL OR CONSEQUENTIAL DAMAGES
(INCLUDING LOSS OF PROFITS) ARISING OUT OF THE USE OR INABILITY TO USE
THE SOFTWARE WHETHER BASED ON A CLAIM UNDER CONTRACT, TORT OR OTHER LEGAL
THEORY, EVEN IF ARM WAS ADVISED OF THE POSSIBILITY OF SUCH DAMAGES.

ARM does not seek to limit or exclude liability for death or personal injury
arising from ARM's negligence or ARM’s fraud and because some jurisdictions
do not permit the exclusion or limitation of liability for consequential
or incidental damages the above limitation relating to liability for
consequential damages may not apply to you.

NOTWITHSTANDING ANYTHING TO THE CONTRARY CONTAINED IN THIS LICENCE, THE
MAXIMUM LIABILITY OF ARM TO YOU IN AGGREGATE FOR ALL CLAIMS MADE AGAINST
ARM IN CONTRACT TORT OR OTHERWISE UNDER OR IN CONNECTION WITH THE SUBJECT
MATTER OF THIS LICENCE SHALL NOT EXCEED THE GREATER OF: (I) THE TOTAL OF
SUMS PAID BY YOU TO ARM (IF ANY) FOR THIS LICENCE; AND (II) $10.00 USD.
THE EXISTENCE OF MORE THAN ONE CLAIM WILL NOT ENLARGE OR EXTEND THE LIMIT.


6. U.S. GOVERNMENT END USERS.
US Government Restrictions: Use, duplication, reproduction, release,
modification, disclosure or transfer of the Software is restricted in
accordance with the terms of this Licence.


7. TERM AND TERMINATION.
This Licence shall remain in force until terminated by you or by ARM.
Without prejudice to any of its other rights if you are in breach of any
of the terms and conditions of this Licence then ARM may terminate this
Licence immediately upon giving written notice to you or on thirty (30)
days written notice without cause. You may terminate this Licence at
any time. Upon termination of this Licence by you or by ARM , you shall
stop using the Software and destroy all copies of the Software in your
possession, together with all documentation and related materials.
The provisions of clauses 2, 3, 4, 5, 6, 7, and 8 shall survive
termination of this Licence.

8. GENERAL.
This Licence is governed by English Law. Except where ARM agrees otherwise
in: (i) a written contract signed by you and ARM; or (ii) a written
contract provided by ARM and accepted by you, this is the only
agreement between you and ARM relating to the Software and it may
only be modified by written agreement between you and ARM. Except as
expressly agreed in writing, this Licence may not be modified by purchase
orders, advertising or other representation by any person. If any clause
or sentence in this Licence is held by a court of law to be illegal or
unenforceable the remaining provisions of this Licence shall not be affected
thereby. The failure by ARM to enforce any of the provisions of this Licence,
unless waived in writing, shall not constitute a waiver of ARM's rights to
enforce such provision or any other provision of this Licence in the future.

The Software provided under this License may be subject to U.K., European Union,
and U.S. export control and sanctions laws and regulations, including the U.S.
Export Administration Regulations (“EAR”) (hereafter collectively referred to
as “Export Regulations”). The parties agree to comply fully with all applicable
Export Regulations. You agree that you shall not, either directly or indirectly,
export in breach of the Export Regulations the Software received under this
License, nor any direct products thereof: (i) to any country, company or person
subject to export restrictions or sanctions under the applicable Export Regulations
without required export authorisation; or (ii) for any prohibited end use, which
at the time of export requires an export license or other governmental approval,
without first obtaining such license or approval. The specific export controls
applicable to the Software is determined by the relevant ECCN. Arm will provide
ECCNs for licensed products upon request to tradecompliance@arm.com. You are
responsible for determining the jurisdiction and classification of the designs
you create the Software. The Software  provided under this License are dual-use,
and are not listed on the UK Military List, nor are they subject to the
International Traffic in Arms Regulations (ITAR), the 600 Series of the EAR or
other military export control regimes. The parties are prohibited from sharing
ITAR-controlled technical data, 600 series-controlled technology, other export
controlled military data, or any other data that might require an export license
or other export authorisation without prior written consent from the other party.
Further, Arm is expressly authorised to use non-U.S. citizens for the performance
of this License with the exception of nationals of Country Group E:1 and E:2 as
listed in Supp. 1 to Part 740 of the EAR, which shall only be permitted in full
compliance with all applicable laws.
```

## structured-zstd 0.4.4 — Apache License 2.0

The full licence text follows, verbatim from the packaged `LICENSE`.

```text

                                 Apache License
                           Version 2.0, January 2004
                        http://www.apache.org/licenses/

   TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

   1. Definitions.

      "License" shall mean the terms and conditions for use, reproduction,
      and distribution as defined by Sections 1 through 9 of this document.

      "Licensor" shall mean the copyright owner or entity authorized by
      the copyright owner that is granting the License.

      "Legal Entity" shall mean the union of the acting entity and all
      other entities that control, are controlled by, or are under common
      control with that entity. For the purposes of this definition,
      "control" means (i) the power, direct or indirect, to cause the
      direction or management of such entity, whether by contract or
      otherwise, or (ii) ownership of fifty percent (50%) or more of the
      outstanding shares, or (iii) beneficial ownership of such entity.

      "You" (or "Your") shall mean an individual or Legal Entity
      exercising permissions granted by this License.

      "Source" form shall mean the preferred form for making modifications,
      including but not limited to software source code, documentation
      source, and configuration files.

      "Object" form shall mean any form resulting from mechanical
      transformation or translation of a Source form, including but
      not limited to compiled object code, generated documentation,
      and conversions to other media types.

      "Work" shall mean the work of authorship, whether in Source or
      Object form, made available under the License, as indicated by a
      copyright notice that is included in or attached to the work
      (an example is provided in the Appendix below).

      "Derivative Works" shall mean any work, whether in Source or Object
      form, that is based on (or derived from) the Work and for which the
      editorial revisions, annotations, elaborations, or other modifications
      represent, as a whole, an original work of authorship. For the purposes
      of this License, Derivative Works shall not include works that remain
      separable from, or merely link (or bind by name) to the interfaces of,
      the Work and Derivative Works thereof.

      "Contribution" shall mean any work of authorship, including
      the original version of the Work and any modifications or additions
      to that Work or Derivative Works thereof, that is intentionally
      submitted to Licensor for inclusion in the Work by the copyright owner
      or by an individual or Legal Entity authorized to submit on behalf of
      the copyright owner. For the purposes of this definition, "submitted"
      means any form of electronic, verbal, or written communication sent
      to the Licensor or its representatives, including but not limited to
      communication on electronic mailing lists, source code control systems,
      and issue tracking systems that are managed by, or on behalf of, the
      Licensor for the purpose of discussing and improving the Work, but
      excluding communication that is conspicuously marked or otherwise
      designated in writing by the copyright owner as "Not a Contribution."

      "Contributor" shall mean Licensor and any individual or Legal Entity
      on behalf of whom a Contribution has been received by Licensor and
      subsequently incorporated within the Work.

   2. Grant of Copyright License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      copyright license to reproduce, prepare Derivative Works of,
      publicly display, publicly perform, sublicense, and distribute the
      Work and such Derivative Works in Source or Object form.

   3. Grant of Patent License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      (except as stated in this section) patent license to make, have made,
      use, offer to sell, sell, import, and otherwise transfer the Work,
      where such license applies only to those patent claims licensable
      by such Contributor that are necessarily infringed by their
      Contribution(s) alone or by combination of their Contribution(s)
      with the Work to which such Contribution(s) was submitted. If You
      institute patent litigation against any entity (including a
      cross-claim or counterclaim in a lawsuit) alleging that the Work
      or a Contribution incorporated within the Work constitutes direct
      or contributory patent infringement, then any patent licenses
      granted to You under this License for that Work shall terminate
      as of the date such litigation is filed.

   4. Redistribution. You may reproduce and distribute copies of the
      Work or Derivative Works thereof in any medium, with or without
      modifications, and in Source or Object form, provided that You
      meet the following conditions:

      (a) You must give any other recipients of the Work or
          Derivative Works a copy of this License; and

      (b) You must cause any modified files to carry prominent notices
          stating that You changed the files; and

      (c) You must retain, in the Source form of any Derivative Works
          that You distribute, all copyright, patent, trademark, and
          attribution notices from the Source form of the Work,
          excluding those notices that do not pertain to any part of
          the Derivative Works; and

      (d) If the Work includes a "NOTICE" text file as part of its
          distribution, then any Derivative Works that You distribute must
          include a readable copy of the attribution notices contained
          within such NOTICE file, excluding those notices that do not
          pertain to any part of the Derivative Works, in at least one
          of the following places: within a NOTICE text file distributed
          as part of the Derivative Works; within the Source form or
          documentation, if provided along with the Derivative Works; or,
          within a display generated by the Derivative Works, if and
          wherever such third-party notices normally appear. The contents
          of the NOTICE file are for informational purposes only and
          do not modify the License. You may add Your own attribution
          notices within Derivative Works that You distribute, alongside
          or as an addendum to the NOTICE text from the Work, provided
          that such additional attribution notices cannot be construed
          as modifying the License.

      You may add Your own copyright statement to Your modifications and
      may provide additional or different license terms and conditions
      for use, reproduction, or distribution of Your modifications, or
      for any such Derivative Works as a whole, provided Your use,
      reproduction, and distribution of the Work otherwise complies with
      the conditions stated in this License.

   5. Submission of Contributions. Unless You explicitly state otherwise,
      any Contribution intentionally submitted for inclusion in the Work
      by You to the Licensor shall be under the terms and conditions of
      this License, without any additional terms or conditions.
      Notwithstanding the above, nothing herein shall supersede or modify
      the terms of any separate license agreement you may have executed
      with Licensor regarding such Contributions.

   6. Trademarks. This License does not grant permission to use the trade
      names, trademarks, service marks, or product names of the Licensor,
      except as required for reasonable and customary use in describing the
      origin of the Work and reproducing the content of the NOTICE file.

   7. Disclaimer of Warranty. Unless required by applicable law or
      agreed to in writing, Licensor provides the Work (and each
      Contributor provides its Contributions) on an "AS IS" BASIS,
      WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
      implied, including, without limitation, any warranties or conditions
      of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
      PARTICULAR PURPOSE. You are solely responsible for determining the
      appropriateness of using or redistributing the Work and assume any
      risks associated with Your exercise of permissions under this License.

   8. Limitation of Liability. In no event and under no legal theory,
      whether in tort (including negligence), contract, or otherwise,
      unless required by applicable law (such as deliberate and grossly
      negligent acts) or agreed to in writing, shall any Contributor be
      liable to You for damages, including any direct, indirect, special,
      incidental, or consequential damages of any character arising as a
      result of this License or out of the use or inability to use the
      Work (including but not limited to damages for loss of goodwill,
      work stoppage, computer failure or malfunction, or any and all
      other commercial damages or losses), even if such Contributor
      has been advised of the possibility of such damages.

   9. Accepting Warranty or Additional Liability. While redistributing
      the Work or Derivative Works thereof, You may choose to offer,
      and charge a fee for, acceptance of support, warranty, indemnity,
      or other liability obligations and/or rights consistent with this
      License. However, in accepting such obligations, You may act only
      on Your own behalf and on Your sole responsibility, not on behalf
      of any other Contributor, and only if You agree to indemnify,
      defend, and hold each Contributor harmless for any liability
      incurred by, or claims asserted against, such Contributor by reason
      of your accepting any such warranty or additional liability.

   END OF TERMS AND CONDITIONS

   APPENDIX: How to apply the Apache License to your work.

      To apply the Apache License to your work, attach the following
      boilerplate notice, with the fields enclosed by brackets "[]"
      replaced with your own identifying information. (Don't include
      the brackets!)  The text should be enclosed in the appropriate
      comment syntax for the file format. We also recommend that a
      file or class name and description of purpose be included on the
      same "printed page" as the copyright notice for easier
      identification within third-party archives.

   Copyright 2026 Dmitry Prudnikov

   Licensed under the Apache License, Version 2.0 (the "License");
   you may not use this file except in compliance with the License.
   You may obtain a copy of the License at

       http://www.apache.org/licenses/LICENSE-2.0

   Unless required by applicable law or agreed to in writing, software
   distributed under the License is distributed on an "AS IS" BASIS,
   WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
   See the License for the specific language governing permissions and
   limitations under the License.
```

<!-- BEGIN GENERATED LICENCE INVENTORY: audit_licenses.py -->

## Audit inventory

Generated by `python3 tools/r9-toolchain/scripts/audit_licenses.py --write`; checked by the same script without `--write`.  Do not hand-edit between the markers.

- **119** `Cargo.lock` files and **144** `Cargo.toml` files scanned across the repository.
- **512** third-party registry crates, deduplicated by (name, version, Cargo.lock checksum).
- **11** single-licensed `Apache-2.0` components: `structured-zstd 0.4.4` is the verbatim entry above; the others follow.
- **344** dual-licensed `MIT OR Apache-2.0` components, MIT elected, summarised below.
- **157** other permissive components, summarised below.
- **1** published package(s) carry a NOTICE file; its text is reproduced under **Notices**.
- **0** elected copyleft, LGPL, AGPL or MPL-2.0 licences.

### How the election works

Each crate's published `Cargo.toml` carries an SPDX expression.  Where the expression offers a choice, r9 elects the first permissive licence in this order: MIT, Apache-2.0, BSD-3-Clause, BSD-2-Clause, ISC, Zlib, 0BSD, Unicode-3.0, bzip2-1.0.6, Unlicense, CC0-1.0, MIT-0, MulanPSL-2.0.  An `AND` expression requires every part.  A copyleft alternative that is not elected is recorded, never used.

The audit verifies every `.crate` archive's sha256 against its `Cargo.lock` checksum before reading the licence.  It scans the published package's file names for any name containing `notice` (case-insensitive) and never invents a NOTICE.

### Single-licensed Apache-2.0 components

These packages declare exactly `Apache-2.0`.  Their full licence texts are reproduced with each entry; the four packages that publish no licence file point at the canonical Apache-2.0 text above.

### `codespan-reporting` 0.11.1 — Apache License 2.0

| Field | Value |
|---|---|
| Component | `codespan-reporting` |
| Version | `0.11.1` |
| Licence (SPDX) | `Apache-2.0` |
| Cargo.lock checksum | `3538270d33cc669650c4b093848450d380def10c331d38c768e34cac80576e6e` |
| Source | https://crates.io/crates/codespan-reporting/0.11.1 |
| Packaged licence file(s) | **none** |
| NOTICE in the published package | **none** — `find . -iname "*notice*"` on the published package finds no file |

The published package carries no licence file.  Its packaged `Cargo.toml` declares `license = "Apache-2.0"`; the canonical Apache License 2.0 text reproduced above (from `structured-zstd 0.4.4`) is the required licence text.

### `gethostname` 1.1.0 — Apache License 2.0

| Field | Value |
|---|---|
| Component | `gethostname` |
| Version | `1.1.0` |
| Licence (SPDX) | `Apache-2.0` |
| Cargo.lock checksum | `1bd49230192a3797a9a4d6abe9b3eed6f7fa4c8a8a4947977c6f80025f92cbd8` |
| Source | https://crates.io/crates/gethostname/1.1.0 |
| Packaged licence file(s) | `LICENSE` (sha256 `a60eea817514531668d7e00765731449fe14d059d3249e0bc93b36de45f759f2`) |
| NOTICE in the published package | **none** — `find . -iname "*notice*"` on the published package finds no file |

The published package's `LICENSE` follows verbatim (sha256 `a60eea817514531668d7e00765731449fe14d059d3249e0bc93b36de45f759f2`):

```text
                              Apache License
                        Version 2.0, January 2004
                     http://www.apache.org/licenses/

TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

1. Definitions.

   "License" shall mean the terms and conditions for use, reproduction,
   and distribution as defined by Sections 1 through 9 of this document.

   "Licensor" shall mean the copyright owner or entity authorized by
   the copyright owner that is granting the License.

   "Legal Entity" shall mean the union of the acting entity and all
   other entities that control, are controlled by, or are under common
   control with that entity. For the purposes of this definition,
   "control" means (i) the power, direct or indirect, to cause the
   direction or management of such entity, whether by contract or
   otherwise, or (ii) ownership of fifty percent (50%) or more of the
   outstanding shares, or (iii) beneficial ownership of such entity.

   "You" (or "Your") shall mean an individual or Legal Entity
   exercising permissions granted by this License.

   "Source" form shall mean the preferred form for making modifications,
   including but not limited to software source code, documentation
   source, and configuration files.

   "Object" form shall mean any form resulting from mechanical
   transformation or translation of a Source form, including but
   not limited to compiled object code, generated documentation,
   and conversions to other media types.

   "Work" shall mean the work of authorship, whether in Source or
   Object form, made available under the License, as indicated by a
   copyright notice that is included in or attached to the work
   (an example is provided in the Appendix below).

   "Derivative Works" shall mean any work, whether in Source or Object
   form, that is based on (or derived from) the Work and for which the
   editorial revisions, annotations, elaborations, or other modifications
   represent, as a whole, an original work of authorship. For the purposes
   of this License, Derivative Works shall not include works that remain
   separable from, or merely link (or bind by name) to the interfaces of,
   the Work and Derivative Works thereof.

   "Contribution" shall mean any work of authorship, including
   the original version of the Work and any modifications or additions
   to that Work or Derivative Works thereof, that is intentionally
   submitted to Licensor for inclusion in the Work by the copyright owner
   or by an individual or Legal Entity authorized to submit on behalf of
   the copyright owner. For the purposes of this definition, "submitted"
   means any form of electronic, verbal, or written communication sent
   to the Licensor or its representatives, including but not limited to
   communication on electronic mailing lists, source code control systems,
   and issue tracking systems that are managed by, or on behalf of, the
   Licensor for the purpose of discussing and improving the Work, but
   excluding communication that is conspicuously marked or otherwise
   designated in writing by the copyright owner as "Not a Contribution."

   "Contributor" shall mean Licensor and any individual or Legal Entity
   on behalf of whom a Contribution has been received by Licensor and
   subsequently incorporated within the Work.

2. Grant of Copyright License. Subject to the terms and conditions of
   this License, each Contributor hereby grants to You a perpetual,
   worldwide, non-exclusive, no-charge, royalty-free, irrevocable
   copyright license to reproduce, prepare Derivative Works of,
   publicly display, publicly perform, sublicense, and distribute the
   Work and such Derivative Works in Source or Object form.

3. Grant of Patent License. Subject to the terms and conditions of
   this License, each Contributor hereby grants to You a perpetual,
   worldwide, non-exclusive, no-charge, royalty-free, irrevocable
   (except as stated in this section) patent license to make, have made,
   use, offer to sell, sell, import, and otherwise transfer the Work,
   where such license applies only to those patent claims licensable
   by such Contributor that are necessarily infringed by their
   Contribution(s) alone or by combination of their Contribution(s)
   with the Work to which such Contribution(s) was submitted. If You
   institute patent litigation against any entity (including a
   cross-claim or counterclaim in a lawsuit) alleging that the Work
   or a Contribution incorporated within the Work constitutes direct
   or contributory patent infringement, then any patent licenses
   granted to You under this License for that Work shall terminate
   as of the date such litigation is filed.

4. Redistribution. You may reproduce and distribute copies of the
   Work or Derivative Works thereof in any medium, with or without
   modifications, and in Source or Object form, provided that You
   meet the following conditions:

   (a) You must give any other recipients of the Work or
       Derivative Works a copy of this License; and

   (b) You must cause any modified files to carry prominent notices
       stating that You changed the files; and

   (c) You must retain, in the Source form of any Derivative Works
       that You distribute, all copyright, patent, trademark, and
       attribution notices from the Source form of the Work,
       excluding those notices that do not pertain to any part of
       the Derivative Works; and

   (d) If the Work includes a "NOTICE" text file as part of its
       distribution, then any Derivative Works that You distribute must
       include a readable copy of the attribution notices contained
       within such NOTICE file, excluding those notices that do not
       pertain to any part of the Derivative Works, in at least one
       of the following places: within a NOTICE text file distributed
       as part of the Derivative Works; within the Source form or
       documentation, if provided along with the Derivative Works; or,
       within a display generated by the Derivative Works, if and
       wherever such third-party notices normally appear. The contents
       of the NOTICE file are for informational purposes only and
       do not modify the License. You may add Your own attribution
       notices within Derivative Works that You distribute, alongside
       or as an addendum to the NOTICE text from the Work, provided
       that such additional attribution notices cannot be construed
       as modifying the License.

   You may add Your own copyright statement to Your modifications and
   may provide additional or different license terms and conditions
   for use, reproduction, or distribution of Your modifications, or
   for any such Derivative Works as a whole, provided Your use,
   reproduction, and distribution of the Work otherwise complies with
   the conditions stated in this License.

5. Submission of Contributions. Unless You explicitly state otherwise,
   any Contribution intentionally submitted for inclusion in the Work
   by You to the Licensor shall be under the terms and conditions of
   this License, without any additional terms or conditions.
   Notwithstanding the above, nothing herein shall supersede or modify
   the terms of any separate license agreement you may have executed
   with Licensor regarding such Contributions.

6. Trademarks. This License does not grant permission to use the trade
   names, trademarks, service marks, or product names of the Licensor,
   except as required for reasonable and customary use in describing the
   origin of the Work and reproducing the content of the NOTICE file.

7. Disclaimer of Warranty. Unless required by applicable law or
   agreed to in writing, Licensor provides the Work (and each
   Contributor provides its Contributions) on an "AS IS" BASIS,
   WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
   implied, including, without limitation, any warranties or conditions
   of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
   PARTICULAR PURPOSE. You are solely responsible for determining the
   appropriateness of using or redistributing the Work and assume any
   risks associated with Your exercise of permissions under this License.

8. Limitation of Liability. In no event and under no legal theory,
   whether in tort (including negligence), contract, or otherwise,
   unless required by applicable law (such as deliberate and grossly
   negligent acts) or agreed to in writing, shall any Contributor be
   liable to You for damages, including any direct, indirect, special,
   incidental, or consequential damages of any character arising as a
   result of this License or out of the use or inability to use the
   Work (including but not limited to damages for loss of goodwill,
   work stoppage, computer failure or malfunction, or any and all
   other commercial damages or losses), even if such Contributor
   has been advised of the possibility of such damages.

9. Accepting Warranty or Additional Liability. While redistributing
   the Work or Derivative Works thereof, You may choose to offer,
   and charge a fee for, acceptance of support, warranty, indemnity,
   or other liability obligations and/or rights consistent with this
   License. However, in accepting such obligations, You may act only
   on Your own behalf and on Your sole responsibility, not on behalf
   of any other Contributor, and only if You agree to indemnify,
   defend, and hold each Contributor harmless for any liability
   incurred by, or claims asserted against, such Contributor by reason
   of your accepting any such warranty or additional liability.

END OF TERMS AND CONDITIONS

APPENDIX: How to apply the Apache License to your work.

   To apply the Apache License to your work, attach the following
   boilerplate notice, with the fields enclosed by brackets "[]"
   replaced with your own identifying information. (Don't include
   the brackets!)  The text should be enclosed in the appropriate
   comment syntax for the file format. We also recommend that a
   file or class name and description of purpose be included on the
   same "printed page" as the copyright notice for easier
   identification within third-party archives.

Copyright [yyyy] [name of copyright owner]

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

	http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
```

### `gl_generator` 0.14.0 — Apache License 2.0

| Field | Value |
|---|---|
| Component | `gl_generator` |
| Version | `0.14.0` |
| Licence (SPDX) | `Apache-2.0` |
| Cargo.lock checksum | `1a95dfc23a2b4a9a2f5ab41d194f8bfda3cabec42af4e39f08c339eb2a0c124d` |
| Source | https://crates.io/crates/gl_generator/0.14.0 |
| Packaged licence file(s) | **none** |
| NOTICE in the published package | **none** — `find . -iname "*notice*"` on the published package finds no file |

The published package carries no licence file.  Its packaged `Cargo.toml` declares `license = "Apache-2.0"`; the canonical Apache License 2.0 text reproduced above (from `structured-zstd 0.4.4`) is the required licence text.

### `glutin_wgl_sys` 0.6.1 — Apache License 2.0

| Field | Value |
|---|---|
| Component | `glutin_wgl_sys` |
| Version | `0.6.1` |
| Licence (SPDX) | `Apache-2.0` |
| Cargo.lock checksum | `2c4ee00b289aba7a9e5306d57c2d05499b2e5dc427f84ac708bd2c090212cf3e` |
| Source | https://crates.io/crates/glutin_wgl_sys/0.6.1 |
| Packaged licence file(s) | `LICENSE` (sha256 `a4445427440043e8ce6fadf7a43fb906cb0d7f6c573a560a9f142cf9f9bf8ff4`) |
| NOTICE in the published package | **none** — `find . -iname "*notice*"` on the published package finds no file |

The published package's `LICENSE` follows verbatim (sha256 `a4445427440043e8ce6fadf7a43fb906cb0d7f6c573a560a9f142cf9f9bf8ff4`):

```text
Apache License
                           Version 2.0, January 2004
                        http://www.apache.org/licenses/

   TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

   1. Definitions.

      "License" shall mean the terms and conditions for use, reproduction,
      and distribution as defined by Sections 1 through 9 of this document.

      "Licensor" shall mean the copyright owner or entity authorized by
      the copyright owner that is granting the License.

      "Legal Entity" shall mean the union of the acting entity and all
      other entities that control, are controlled by, or are under common
      control with that entity. For the purposes of this definition,
      "control" means (i) the power, direct or indirect, to cause the
      direction or management of such entity, whether by contract or
      otherwise, or (ii) ownership of fifty percent (50%) or more of the
      outstanding shares, or (iii) beneficial ownership of such entity.

      "You" (or "Your") shall mean an individual or Legal Entity
      exercising permissions granted by this License.

      "Source" form shall mean the preferred form for making modifications,
      including but not limited to software source code, documentation
      source, and configuration files.

      "Object" form shall mean any form resulting from mechanical
      transformation or translation of a Source form, including but
      not limited to compiled object code, generated documentation,
      and conversions to other media types.

      "Work" shall mean the work of authorship, whether in Source or
      Object form, made available under the License, as indicated by a
      copyright notice that is included in or attached to the work
      (an example is provided in the Appendix below).

      "Derivative Works" shall mean any work, whether in Source or Object
      form, that is based on (or derived from) the Work and for which the
      editorial revisions, annotations, elaborations, or other modifications
      represent, as a whole, an original work of authorship. For the purposes
      of this License, Derivative Works shall not include works that remain
      separable from, or merely link (or bind by name) to the interfaces of,
      the Work and Derivative Works thereof.

      "Contribution" shall mean any work of authorship, including
      the original version of the Work and any modifications or additions
      to that Work or Derivative Works thereof, that is intentionally
      submitted to Licensor for inclusion in the Work by the copyright owner
      or by an individual or Legal Entity authorized to submit on behalf of
      the copyright owner. For the purposes of this definition, "submitted"
      means any form of electronic, verbal, or written communication sent
      to the Licensor or its representatives, including but not limited to
      communication on electronic mailing lists, source code control systems,
      and issue tracking systems that are managed by, or on behalf of, the
      Licensor for the purpose of discussing and improving the Work, but
      excluding communication that is conspicuously marked or otherwise
      designated in writing by the copyright owner as "Not a Contribution."

      "Contributor" shall mean Licensor and any individual or Legal Entity
      on behalf of whom a Contribution has been received by Licensor and
      subsequently incorporated within the Work.

   2. Grant of Copyright License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      copyright license to reproduce, prepare Derivative Works of,
      publicly display, publicly perform, sublicense, and distribute the
      Work and such Derivative Works in Source or Object form.

   3. Grant of Patent License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      (except as stated in this section) patent license to make, have made,
      use, offer to sell, sell, import, and otherwise transfer the Work,
      where such license applies only to those patent claims licensable
      by such Contributor that are necessarily infringed by their
      Contribution(s) alone or by combination of their Contribution(s)
      with the Work to which such Contribution(s) was submitted. If You
      institute patent litigation against any entity (including a
      cross-claim or counterclaim in a lawsuit) alleging that the Work
      or a Contribution incorporated within the Work constitutes direct
      or contributory patent infringement, then any patent licenses
      granted to You under this License for that Work shall terminate
      as of the date such litigation is filed.

   4. Redistribution. You may reproduce and distribute copies of the
      Work or Derivative Works thereof in any medium, with or without
      modifications, and in Source or Object form, provided that You
      meet the following conditions:

      (a) You must give any other recipients of the Work or
          Derivative Works a copy of this License; and

      (b) You must cause any modified files to carry prominent notices
          stating that You changed the files; and

      (c) You must retain, in the Source form of any Derivative Works
          that You distribute, all copyright, patent, trademark, and
          attribution notices from the Source form of the Work,
          excluding those notices that do not pertain to any part of
          the Derivative Works; and

      (d) If the Work includes a "NOTICE" text file as part of its
          distribution, then any Derivative Works that You distribute must
          include a readable copy of the attribution notices contained
          within such NOTICE file, excluding those notices that do not
          pertain to any part of the Derivative Works, in at least one
          of the following places: within a NOTICE text file distributed
          as part of the Derivative Works; within the Source form or
          documentation, if provided along with the Derivative Works; or,
          within a display generated by the Derivative Works, if and
          wherever such third-party notices normally appear. The contents
          of the NOTICE file are for informational purposes only and
          do not modify the License. You may add Your own attribution
          notices within Derivative Works that You distribute, alongside
          or as an addendum to the NOTICE text from the Work, provided
          that such additional attribution notices cannot be construed
          as modifying the License.

      You may add Your own copyright statement to Your modifications and
      may provide additional or different license terms and conditions
      for use, reproduction, or distribution of Your modifications, or
      for any such Derivative Works as a whole, provided Your use,
      reproduction, and distribution of the Work otherwise complies with
      the conditions stated in this License.

   5. Submission of Contributions. Unless You explicitly state otherwise,
      any Contribution intentionally submitted for inclusion in the Work
      by You to the Licensor shall be under the terms and conditions of
      this License, without any additional terms or conditions.
      Notwithstanding the above, nothing herein shall supersede or modify
      the terms of any separate license agreement you may have executed
      with Licensor regarding such Contributions.

   6. Trademarks. This License does not grant permission to use the trade
      names, trademarks, service marks, or product names of the Licensor,
      except as required for reasonable and customary use in describing the
      origin of the Work and reproducing the content of the NOTICE file.

   7. Disclaimer of Warranty. Unless required by applicable law or
      agreed to in writing, Licensor provides the Work (and each
      Contributor provides its Contributions) on an "AS IS" BASIS,
      WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
      implied, including, without limitation, any warranties or conditions
      of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
      PARTICULAR PURPOSE. You are solely responsible for determining the
      appropriateness of using or redistributing the Work and assume any
      risks associated with Your exercise of permissions under this License.

   8. Limitation of Liability. In no event and under no legal theory,
      whether in tort (including negligence), contract, or otherwise,
      unless required by applicable law (such as deliberate and grossly
      negligent acts) or agreed to in writing, shall any Contributor be
      liable to You for damages, including any direct, indirect, special,
      incidental, or consequential damages of any character arising as a
      result of this License or out of the use or inability to use the
      Work (including but not limited to damages for loss of goodwill,
      work stoppage, computer failure or malfunction, or any and all
      other commercial damages or losses), even if such Contributor
      has been advised of the possibility of such damages.

   9. Accepting Warranty or Additional Liability. While redistributing
      the Work or Derivative Works thereof, You may choose to offer,
      and charge a fee for, acceptance of support, warranty, indemnity,
      or other liability obligations and/or rights consistent with this
      License. However, in accepting such obligations, You may act only
      on Your own behalf and on Your sole responsibility, not on behalf
      of any other Contributor, and only if You agree to indemnify,
      defend, and hold each Contributor harmless for any liability
      incurred by, or claims asserted against, such Contributor by reason
      of your accepting any such warranty or additional liability.

   END OF TERMS AND CONDITIONS

   APPENDIX: How to apply the Apache License to your work.

      To apply the Apache License to your work, attach the following
      boilerplate notice, with the fields enclosed by brackets "{}"
      replaced with your own identifying information. (Don't include
      the brackets!)  The text should be enclosed in the appropriate
      comment syntax for the file format. We also recommend that a
      file or class name and description of purpose be included on the
      same "printed page" as the copyright notice for easier
      identification within third-party archives.

   Copyright 2022 Kirill Chibisov

   Licensed under the Apache License, Version 2.0 (the "License");
   you may not use this file except in compliance with the License.
   You may obtain a copy of the License at

       http://www.apache.org/licenses/LICENSE-2.0

   Unless required by applicable law or agreed to in writing, software
   distributed under the License is distributed on an "AS IS" BASIS,
   WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
   See the License for the specific language governing permissions and
   limitations under the License.
```

### `khronos_api` 3.1.0 — Apache License 2.0

| Field | Value |
|---|---|
| Component | `khronos_api` |
| Version | `3.1.0` |
| Licence (SPDX) | `Apache-2.0` |
| Cargo.lock checksum | `e2db585e1d738fc771bf08a151420d3ed193d9d895a36df7f6f8a9456b911ddc` |
| Source | https://crates.io/crates/khronos_api/3.1.0 |
| Packaged licence file(s) | **none** |
| NOTICE in the published package | **none** — `find . -iname "*notice*"` on the published package finds no file |

The published package carries no licence file.  Its packaged `Cargo.toml` declares `license = "Apache-2.0"`; the canonical Apache License 2.0 text reproduced above (from `structured-zstd 0.4.4`) is the required licence text.

### `lzma-rust2` 0.26.1 — Apache License 2.0

| Field | Value |
|---|---|
| Component | `lzma-rust2` |
| Version | `0.26.1` |
| Licence (SPDX) | `Apache-2.0` |
| Cargo.lock checksum | `77b1ef24c57b441d91c7f70c72848ba55b1cf17838843d0a4ea75a9115284221` |
| Source | https://crates.io/crates/lzma-rust2/0.26.1 |
| Packaged licence file(s) | `LICENSE` (sha256 `43070e2d4e532684de521b885f385d0841030efa2b1a20bafb76133a5e1379c1`) |
| NOTICE in the published package | **none** — `find . -iname "*notice*"` on the published package finds no file |

The published package's `LICENSE` follows verbatim (sha256 `43070e2d4e532684de521b885f385d0841030efa2b1a20bafb76133a5e1379c1`):

```text
                                 Apache License
                           Version 2.0, January 2004
                        http://www.apache.org/licenses/

   TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

   1. Definitions.

      "License" shall mean the terms and conditions for use, reproduction,
      and distribution as defined by Sections 1 through 9 of this document.

      "Licensor" shall mean the copyright owner or entity authorized by
      the copyright owner that is granting the License.

      "Legal Entity" shall mean the union of the acting entity and all
      other entities that control, are controlled by, or are under common
      control with that entity. For the purposes of this definition,
      "control" means (i) the power, direct or indirect, to cause the
      direction or management of such entity, whether by contract or
      otherwise, or (ii) ownership of fifty percent (50%) or more of the
      outstanding shares, or (iii) beneficial ownership of such entity.

      "You" (or "Your") shall mean an individual or Legal Entity
      exercising permissions granted by this License.

      "Source" form shall mean the preferred form for making modifications,
      including but not limited to software source code, documentation
      source, and configuration files.

      "Object" form shall mean any form resulting from mechanical
      transformation or translation of a Source form, including but
      not limited to compiled object code, generated documentation,
      and conversions to other media types.

      "Work" shall mean the work of authorship, whether in Source or
      Object form, made available under the License, as indicated by a
      copyright notice that is included in or attached to the work
      (an example is provided in the Appendix below).

      "Derivative Works" shall mean any work, whether in Source or Object
      form, that is based on (or derived from) the Work and for which the
      editorial revisions, annotations, elaborations, or other modifications
      represent, as a whole, an original work of authorship. For the purposes
      of this License, Derivative Works shall not include works that remain
      separable from, or merely link (or bind by name) to the interfaces of,
      the Work and Derivative Works thereof.

      "Contribution" shall mean any work of authorship, including
      the original version of the Work and any modifications or additions
      to that Work or Derivative Works thereof, that is intentionally
      submitted to Licensor for inclusion in the Work by the copyright owner
      or by an individual or Legal Entity authorized to submit on behalf of
      the copyright owner. For the purposes of this definition, "submitted"
      means any form of electronic, verbal, or written communication sent
      to the Licensor or its representatives, including but not limited to
      communication on electronic mailing lists, source code control systems,
      and issue tracking systems that are managed by, or on behalf of, the
      Licensor for the purpose of discussing and improving the Work, but
      excluding communication that is conspicuously marked or otherwise
      designated in writing by the copyright owner as "Not a Contribution."

      "Contributor" shall mean Licensor and any individual or Legal Entity
      on behalf of whom a Contribution has been received by Licensor and
      subsequently incorporated within the Work.

   2. Grant of Copyright License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      copyright license to reproduce, prepare Derivative Works of,
      publicly display, publicly perform, sublicense, and distribute the
      Work and such Derivative Works in Source or Object form.

   3. Grant of Patent License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      (except as stated in this section) patent license to make, have made,
      use, offer to sell, sell, import, and otherwise transfer the Work,
      where such license applies only to those patent claims licensable
      by such Contributor that are necessarily infringed by their
      Contribution(s) alone or by combination of their Contribution(s)
      with the Work to which such Contribution(s) was submitted. If You
      institute patent litigation against any entity (including a
      cross-claim or counterclaim in a lawsuit) alleging that the Work
      or a Contribution incorporated within the Work constitutes direct
      or contributory patent infringement, then any patent licenses
      granted to You under this License for that Work shall terminate
      as of the date such litigation is filed.

   4. Redistribution. You may reproduce and distribute copies of the
      Work or Derivative Works thereof in any medium, with or without
      modifications, and in Source or Object form, provided that You
      meet the following conditions:

      (a) You must give any other recipients of the Work or
          Derivative Works a copy of this License; and

      (b) You must cause any modified files to carry prominent notices
          stating that You changed the files; and

      (c) You must retain, in the Source form of any Derivative Works
          that You distribute, all copyright, patent, trademark, and
          attribution notices from the Source form of the Work,
          excluding those notices that do not pertain to any part of
          the Derivative Works; and

      (d) If the Work includes a "NOTICE" text file as part of its
          distribution, then any Derivative Works that You distribute must
          include a readable copy of the attribution notices contained
          within such NOTICE file, excluding those notices that do not
          pertain to any part of the Derivative Works, in at least one
          of the following places: within a NOTICE text file distributed
          as part of the Derivative Works; within the Source form or
          documentation, if provided along with the Derivative Works; or,
          within a display generated by the Derivative Works, if and
          wherever such third-party notices normally appear. The contents
          of the NOTICE file are for informational purposes only and
          do not modify the License. You may add Your own attribution
          notices within Derivative Works that You distribute, alongside
          or as an addendum to the NOTICE text from the Work, provided
          that such additional attribution notices cannot be construed
          as modifying the License.

      You may add Your own copyright statement to Your modifications and
      may provide additional or different license terms and conditions
      for use, reproduction, or distribution of Your modifications, or
      for any such Derivative Works as a whole, provided Your use,
      reproduction, and distribution of the Work otherwise complies with
      the conditions stated in this License.

   5. Submission of Contributions. Unless You explicitly state otherwise,
      any Contribution intentionally submitted for inclusion in the Work
      by You to the Licensor shall be under the terms and conditions of
      this License, without any additional terms or conditions.
      Notwithstanding the above, nothing herein shall supersede or modify
      the terms of any separate license agreement you may have executed
      with Licensor regarding such Contributions.

   6. Trademarks. This License does not grant permission to use the trade
      names, trademarks, service marks, or product names of the Licensor,
      except as required for reasonable and customary use in describing the
      origin of the Work and reproducing the content of the NOTICE file.

   7. Disclaimer of Warranty. Unless required by applicable law or
      agreed to in writing, Licensor provides the Work (and each
      Contributor provides its Contributions) on an "AS IS" BASIS,
      WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
      implied, including, without limitation, any warranties or conditions
      of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
      PARTICULAR PURPOSE. You are solely responsible for determining the
      appropriateness of using or redistributing the Work and assume any
      risks associated with Your exercise of permissions under this License.

   8. Limitation of Liability. In no event and under no legal theory,
      whether in tort (including negligence), contract, or otherwise,
      unless required by applicable law (such as deliberate and grossly
      negligent acts) or agreed to in writing, shall any Contributor be
      liable to You for damages, including any direct, indirect, special,
      incidental, or consequential damages of any character arising as a
      result of this License or out of the use or inability to use the
      Work (including but not limited to damages for loss of goodwill,
      work stoppage, computer failure or malfunction, or any and all
      other commercial damages or losses), even if such Contributor
      has been advised of the possibility of such damages.

   9. Accepting Warranty or Additional Liability. While redistributing
      the Work or Derivative Works thereof, You may choose to offer,
      and charge a fee for, acceptance of support, warranty, indemnity,
      or other liability obligations and/or rights consistent with this
      License. However, in accepting such obligations, You may act only
      on Your own behalf and on Your sole responsibility, not on behalf
      of any other Contributor, and only if You agree to indemnify,
      defend, and hold each Contributor harmless for any liability
      incurred by, or claims asserted against, such Contributor by reason
      of your accepting any such warranty or additional liability.

   END OF TERMS AND CONDITIONS

   APPENDIX: How to apply the Apache License to your work.

      To apply the Apache License to your work, attach the following
      boilerplate notice, with the fields enclosed by brackets "[]"
      replaced with your own identifying information. (Don't include
      the brackets!)  The text should be enclosed in the appropriate
      comment syntax for the file format. We also recommend that a
      file or class name and description of purpose be included on the
      same "printed page" as the copyright notice for easier
      identification within third-party archives.

   Copyright [yyyy] [name of copyright owner]

   Licensed under the Apache License, Version 2.0 (the "License");
   you may not use this file except in compliance with the License.
   You may obtain a copy of the License at

       http://www.apache.org/licenses/LICENSE-2.0

   Unless required by applicable law or agreed to in writing, software
   distributed under the License is distributed on an "AS IS" BASIS,
   WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
   See the License for the specific language governing permissions and
   limitations under the License.
```

### `oxiarc-lzw` 0.4.2 — Apache License 2.0

| Field | Value |
|---|---|
| Component | `oxiarc-lzw` |
| Version | `0.4.2` |
| Licence (SPDX) | `Apache-2.0` |
| Cargo.lock checksum | `fdbc9cabfa012d717488d5293ff316c6d9e8a3beb5cca86f8b05934151802610` |
| Source | https://crates.io/crates/oxiarc-lzw/0.4.2 |
| Packaged licence file(s) | `LICENSE` (sha256 `b4781e7fb778d80bea41fc259fc48f347373c1d803a646151b491cd514fa62ec`) |
| NOTICE in the published package | **none** — `find . -iname "*notice*"` on the published package finds no file |

The published package's `LICENSE` follows verbatim (sha256 `b4781e7fb778d80bea41fc259fc48f347373c1d803a646151b491cd514fa62ec`):

```text
                              Apache License
                        Version 2.0, January 2004
                     http://www.apache.org/licenses/

TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

1. Definitions.

   "License" shall mean the terms and conditions for use, reproduction,
   and distribution as defined by Sections 1 through 9 of this document.

   "Licensor" shall mean the copyright owner or entity authorized by
   the copyright owner that is granting the License.

   "Legal Entity" shall mean the union of the acting entity and all
   other entities that control, are controlled by, or are under common
   control with that entity. For the purposes of this definition,
   "control" means (i) the power, direct or indirect, to cause the
   direction or management of such entity, whether by contract or
   otherwise, or (ii) ownership of fifty percent (50%) or more of the
   outstanding shares, or (iii) beneficial ownership of such entity.

   "You" (or "Your") shall mean an individual or Legal Entity
   exercising permissions granted by this License.

   "Source" form shall mean the preferred form for making modifications,
   including but not limited to software source code, documentation
   source, and configuration files.

   "Object" form shall mean any form resulting from mechanical
   transformation or translation of a Source form, including but
   not limited to compiled object code, generated documentation,
   and conversions to other media types.

   "Work" shall mean the work of authorship, whether in Source or
   Object form, made available under the License, as indicated by a
   copyright notice that is included in or attached to the work
   (an example is provided in the Appendix below).

   "Derivative Works" shall mean any work, whether in Source or Object
   form, that is based on (or derived from) the Work and for which the
   editorial revisions, annotations, elaborations, or other modifications
   represent, as a whole, an original work of authorship. For the purposes
   of this License, Derivative Works shall not include works that remain
   separable from, or merely link (or bind by name) to the interfaces of,
   the Work and Derivative Works thereof.

   "Contribution" shall mean any work of authorship, including
   the original version of the Work and any modifications or additions
   to that Work or Derivative Works thereof, that is intentionally
   submitted to the Licensor for inclusion in the Work by the copyright owner
   or by an individual or Legal Entity authorized to submit on behalf of
   the copyright owner. For the purposes of this definition, "submitted"
   means any form of electronic, verbal, or written communication sent
   to the Licensor or its representatives, including but not limited to
   communication on electronic mailing lists, source code control systems,
   and issue tracking systems that are managed by, or on behalf of, the
   Licensor for the purpose of discussing and improving the Work, but
   excluding communication that is conspicuously marked or otherwise
   designated in writing by the copyright owner as "Not a Contribution."

   "Contributor" shall mean Licensor and any individual or Legal Entity
   on behalf of whom a Contribution has been received by Licensor and
   subsequently incorporated within the Work.

2. Grant of Copyright License. Subject to the terms and conditions of
   this License, each Contributor hereby grants to You a perpetual,
   worldwide, non-exclusive, no-charge, royalty-free, irrevocable
   copyright license to reproduce, prepare Derivative Works of,
   publicly display, publicly perform, sublicense, and distribute the
   Work and such Derivative Works in Source or Object form.

3. Grant of Patent License. Subject to the terms and conditions of
   this License, each Contributor hereby grants to You a perpetual,
   worldwide, non-exclusive, no-charge, royalty-free, irrevocable
   (except as stated in this section) patent license to make, have made,
   use, offer to sell, sell, import, and otherwise transfer the Work,
   where such license applies only to those patent claims licensable
   by such Contributor that are necessarily infringed by their
   Contribution(s) alone or by combination of their Contribution(s)
   with the Work to which such Contribution(s) was submitted. If You
   institute patent litigation against any entity (including a
   cross-claim or counterclaim in a lawsuit) alleging that the Work
   or a Contribution incorporated within the Work constitutes direct
   or contributory patent infringement, then any patent licenses
   granted to You under this License for that Work shall terminate
   as of the date such litigation is filed.

4. Redistribution. You may reproduce and distribute copies of the
   Work or Derivative Works thereof in any medium, with or without
   modifications, and in Source or Object form, provided that You
   meet the following conditions:

   (a) You must give any other recipients of the Work or
       Derivative Works a copy of this License; and

   (b) You must cause any modified files to carry prominent notices
       stating that You changed the files; and

   (c) You must retain, in the Source form of any Derivative Works
       that You distribute, all copyright, patent, trademark, and
       attribution notices from the Source form of the Work,
       excluding those notices that do not pertain to any part of
       the Derivative Works; and

   (d) If the Work includes a "NOTICE" text file as part of its
       distribution, then any Derivative Works that You distribute must
       include a readable copy of the attribution notices contained
       within such NOTICE file, excluding those notices that do not
       pertain to any part of the Derivative Works, in at least one
       of the following places: within a NOTICE text file distributed
       as part of the Derivative Works; within the Source form or
       documentation, if provided along with the Derivative Works; or,
       within a display generated by the Derivative Works, if and
       wherever such third-party notices normally appear. The contents
       of the NOTICE file are for informational purposes only and
       do not modify the License. You may add Your own attribution
       notices within Derivative Works that You distribute, alongside
       or as an addendum to the NOTICE text from the Work, provided
       that such additional attribution notices cannot be construed
       as modifying the License.

   You may add Your own copyright statement to Your modifications and
   may provide additional or different license terms and conditions
   for use, reproduction, or distribution of Your modifications, or
   for any such Derivative Works as a whole, provided Your use,
   reproduction, and distribution of the Work otherwise complies with
   the conditions stated in this License.

5. Submission of Contributions. Unless You explicitly state otherwise,
   any Contribution intentionally submitted for inclusion in the Work
   by You to the Licensor shall be under the terms and conditions of
   this License, without any additional terms or conditions.
   Notwithstanding the above, nothing herein shall supersede or modify
   the terms of any separate license agreement you may have executed
   with Licensor regarding such Contributions.

6. Trademarks. This License does not grant permission to use the trade
   names, trademarks, service marks, or product names of the Licensor,
   except as required for reasonable and customary use in describing the
   origin of the Work and reproducing the content of the NOTICE file.

7. Disclaimer of Warranty. Unless required by applicable law or
   agreed to in writing, Licensor provides the Work (and each
   Contributor provides its Contributions) on an "AS IS" BASIS,
   WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
   implied, including, without limitation, any warranties or conditions
   of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
   PARTICULAR PURPOSE. You are solely responsible for determining the
   appropriateness of using or redistributing the Work and assume any
   risks associated with Your exercise of permissions under this License.

8. Limitation of Liability. In no event and under no legal theory,
   whether in tort (including negligence), contract, or otherwise,
   unless required by applicable law (such as deliberate and grossly
   negligent acts) or agreed to in writing, shall any Contributor be
   liable to You for damages, including any direct, indirect, special,
   incidental, or consequential damages of any character arising as a
   result of this License or out of the use or inability to use the
   Work (including but not limited to damages for loss of goodwill,
   work stoppage, computer failure or malfunction, or any and all
   other commercial damages or losses), even if such Contributor
   has been advised of the possibility of such damages.

9. Accepting Warranty or Additional Liability. While redistributing
   the Work or Derivative Works thereof, You may choose to offer,
   and charge a fee for, acceptance of support, warranty, indemnity,
   or other liability obligations and/or rights consistent with this
   License. However, in accepting such obligations, You may act only
   on Your own behalf and on Your sole responsibility, not on behalf
   of any other Contributor, and only if You agree to indemnify,
   defend, and hold each Contributor harmless for any liability
   incurred by, or claims asserted against, such Contributor by reason
   of your accepting any such warranty or additional liability.

END OF TERMS AND CONDITIONS

Copyright 2026 COOLJAPAN OU (Team KitaSan)

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

    http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
```

### `spirv` 0.3.0+sdk-1.3.268.0 — Apache License 2.0

| Field | Value |
|---|---|
| Component | `spirv` |
| Version | `0.3.0+sdk-1.3.268.0` |
| Licence (SPDX) | `Apache-2.0` |
| Cargo.lock checksum | `eda41003dc44290527a59b13432d4a0379379fa074b70174882adfbdfd917844` |
| Source | https://crates.io/crates/spirv/0.3.0+sdk-1.3.268.0 |
| Packaged licence file(s) | **none** |
| NOTICE in the published package | **none** — `find . -iname "*notice*"` on the published package finds no file |

The published package carries no licence file.  Its packaged `Cargo.toml` declares `license = "Apache-2.0"`; the canonical Apache License 2.0 text reproduced above (from `structured-zstd 0.4.4`) is the required licence text.

### `winit` 0.30.13 — Apache License 2.0

| Field | Value |
|---|---|
| Component | `winit` |
| Version | `0.30.13` |
| Licence (SPDX) | `Apache-2.0` |
| Cargo.lock checksum | `a6755fa58a9f8350bd1e472d4c3fcc25f824ec358933bba33306d0b63df5978d` |
| Source | https://crates.io/crates/winit/0.30.13 |
| Packaged licence file(s) | `LICENSE` (sha256 `6dc0e068dcf3a5bc8e054205b85b7720e1d49265bbc64bf515d2cf79197df69a`) |
| NOTICE in the published package | **none** — `find . -iname "*notice*"` on the published package finds no file |

The published package's `LICENSE` follows verbatim (sha256 `6dc0e068dcf3a5bc8e054205b85b7720e1d49265bbc64bf515d2cf79197df69a`):

```text
Apache License
                           Version 2.0, January 2004
                        http://www.apache.org/licenses/

   TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

   1. Definitions.

      "License" shall mean the terms and conditions for use, reproduction,
      and distribution as defined by Sections 1 through 9 of this document.

      "Licensor" shall mean the copyright owner or entity authorized by
      the copyright owner that is granting the License.

      "Legal Entity" shall mean the union of the acting entity and all
      other entities that control, are controlled by, or are under common
      control with that entity. For the purposes of this definition,
      "control" means (i) the power, direct or indirect, to cause the
      direction or management of such entity, whether by contract or
      otherwise, or (ii) ownership of fifty percent (50%) or more of the
      outstanding shares, or (iii) beneficial ownership of such entity.

      "You" (or "Your") shall mean an individual or Legal Entity
      exercising permissions granted by this License.

      "Source" form shall mean the preferred form for making modifications,
      including but not limited to software source code, documentation
      source, and configuration files.

      "Object" form shall mean any form resulting from mechanical
      transformation or translation of a Source form, including but
      not limited to compiled object code, generated documentation,
      and conversions to other media types.

      "Work" shall mean the work of authorship, whether in Source or
      Object form, made available under the License, as indicated by a
      copyright notice that is included in or attached to the work
      (an example is provided in the Appendix below).

      "Derivative Works" shall mean any work, whether in Source or Object
      form, that is based on (or derived from) the Work and for which the
      editorial revisions, annotations, elaborations, or other modifications
      represent, as a whole, an original work of authorship. For the purposes
      of this License, Derivative Works shall not include works that remain
      separable from, or merely link (or bind by name) to the interfaces of,
      the Work and Derivative Works thereof.

      "Contribution" shall mean any work of authorship, including
      the original version of the Work and any modifications or additions
      to that Work or Derivative Works thereof, that is intentionally
      submitted to Licensor for inclusion in the Work by the copyright owner
      or by an individual or Legal Entity authorized to submit on behalf of
      the copyright owner. For the purposes of this definition, "submitted"
      means any form of electronic, verbal, or written communication sent
      to the Licensor or its representatives, including but not limited to
      communication on electronic mailing lists, source code control systems,
      and issue tracking systems that are managed by, or on behalf of, the
      Licensor for the purpose of discussing and improving the Work, but
      excluding communication that is conspicuously marked or otherwise
      designated in writing by the copyright owner as "Not a Contribution."

      "Contributor" shall mean Licensor and any individual or Legal Entity
      on behalf of whom a Contribution has been received by Licensor and
      subsequently incorporated within the Work.

   2. Grant of Copyright License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      copyright license to reproduce, prepare Derivative Works of,
      publicly display, publicly perform, sublicense, and distribute the
      Work and such Derivative Works in Source or Object form.

   3. Grant of Patent License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      (except as stated in this section) patent license to make, have made,
      use, offer to sell, sell, import, and otherwise transfer the Work,
      where such license applies only to those patent claims licensable
      by such Contributor that are necessarily infringed by their
      Contribution(s) alone or by combination of their Contribution(s)
      with the Work to which such Contribution(s) was submitted. If You
      institute patent litigation against any entity (including a
      cross-claim or counterclaim in a lawsuit) alleging that the Work
      or a Contribution incorporated within the Work constitutes direct
      or contributory patent infringement, then any patent licenses
      granted to You under this License for that Work shall terminate
      as of the date such litigation is filed.

   4. Redistribution. You may reproduce and distribute copies of the
      Work or Derivative Works thereof in any medium, with or without
      modifications, and in Source or Object form, provided that You
      meet the following conditions:

      (a) You must give any other recipients of the Work or
          Derivative Works a copy of this License; and

      (b) You must cause any modified files to carry prominent notices
          stating that You changed the files; and

      (c) You must retain, in the Source form of any Derivative Works
          that You distribute, all copyright, patent, trademark, and
          attribution notices from the Source form of the Work,
          excluding those notices that do not pertain to any part of
          the Derivative Works; and

      (d) If the Work includes a "NOTICE" text file as part of its
          distribution, then any Derivative Works that You distribute must
          include a readable copy of the attribution notices contained
          within such NOTICE file, excluding those notices that do not
          pertain to any part of the Derivative Works, in at least one
          of the following places: within a NOTICE text file distributed
          as part of the Derivative Works; within the Source form or
          documentation, if provided along with the Derivative Works; or,
          within a display generated by the Derivative Works, if and
          wherever such third-party notices normally appear. The contents
          of the NOTICE file are for informational purposes only and
          do not modify the License. You may add Your own attribution
          notices within Derivative Works that You distribute, alongside
          or as an addendum to the NOTICE text from the Work, provided
          that such additional attribution notices cannot be construed
          as modifying the License.

      You may add Your own copyright statement to Your modifications and
      may provide additional or different license terms and conditions
      for use, reproduction, or distribution of Your modifications, or
      for any such Derivative Works as a whole, provided Your use,
      reproduction, and distribution of the Work otherwise complies with
      the conditions stated in this License.

   5. Submission of Contributions. Unless You explicitly state otherwise,
      any Contribution intentionally submitted for inclusion in the Work
      by You to the Licensor shall be under the terms and conditions of
      this License, without any additional terms or conditions.
      Notwithstanding the above, nothing herein shall supersede or modify
      the terms of any separate license agreement you may have executed
      with Licensor regarding such Contributions.

   6. Trademarks. This License does not grant permission to use the trade
      names, trademarks, service marks, or product names of the Licensor,
      except as required for reasonable and customary use in describing the
      origin of the Work and reproducing the content of the NOTICE file.

   7. Disclaimer of Warranty. Unless required by applicable law or
      agreed to in writing, Licensor provides the Work (and each
      Contributor provides its Contributions) on an "AS IS" BASIS,
      WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
      implied, including, without limitation, any warranties or conditions
      of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
      PARTICULAR PURPOSE. You are solely responsible for determining the
      appropriateness of using or redistributing the Work and assume any
      risks associated with Your exercise of permissions under this License.

   8. Limitation of Liability. In no event and under no legal theory,
      whether in tort (including negligence), contract, or otherwise,
      unless required by applicable law (such as deliberate and grossly
      negligent acts) or agreed to in writing, shall any Contributor be
      liable to You for damages, including any direct, indirect, special,
      incidental, or consequential damages of any character arising as a
      result of this License or out of the use or inability to use the
      Work (including but not limited to damages for loss of goodwill,
      work stoppage, computer failure or malfunction, or any and all
      other commercial damages or losses), even if such Contributor
      has been advised of the possibility of such damages.

   9. Accepting Warranty or Additional Liability. While redistributing
      the Work or Derivative Works thereof, You may choose to offer,
      and charge a fee for, acceptance of support, warranty, indemnity,
      or other liability obligations and/or rights consistent with this
      License. However, in accepting such obligations, You may act only
      on Your own behalf and on Your sole responsibility, not on behalf
      of any other Contributor, and only if You agree to indemnify,
      defend, and hold each Contributor harmless for any liability
      incurred by, or claims asserted against, such Contributor by reason
      of your accepting any such warranty or additional liability.

   END OF TERMS AND CONDITIONS

   APPENDIX: How to apply the Apache License to your work.

      To apply the Apache License to your work, attach the following
      boilerplate notice, with the fields enclosed by brackets "{}"
      replaced with your own identifying information. (Don't include
      the brackets!)  The text should be enclosed in the appropriate
      comment syntax for the file format. We also recommend that a
      file or class name and description of purpose be included on the
      same "printed page" as the copyright notice for easier
      identification within third-party archives.

   Copyright {yyyy} {name of copyright owner}

   Licensed under the Apache License, Version 2.0 (the "License");
   you may not use this file except in compliance with the License.
   You may obtain a copy of the License at

       http://www.apache.org/licenses/LICENSE-2.0

   Unless required by applicable law or agreed to in writing, software
   distributed under the License is distributed on an "AS IS" BASIS,
   WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
   See the License for the specific language governing permissions and
   limitations under the License.
```

### `zopfli` 0.8.4 — Apache License 2.0

| Field | Value |
|---|---|
| Component | `zopfli` |
| Version | `0.8.4` |
| Licence (SPDX) | `Apache-2.0` |
| Cargo.lock checksum | `aaf7fc5d30c28483d93805c4a5e12b05bbb52407fa67c5f8bd552374cd01fb11` |
| Source | https://crates.io/crates/zopfli/0.8.4 |
| Packaged licence file(s) | `COPYING` (sha256 `018b1cb87efdf7a04c2fcc13d57ed63f62149113fb207b27ea13430d64f13513`) |
| NOTICE in the published package | **none** — `find . -iname "*notice*"` on the published package finds no file |

The published package's `COPYING` follows verbatim (sha256 `018b1cb87efdf7a04c2fcc13d57ed63f62149113fb207b27ea13430d64f13513`):

```text
                                 Apache License
                           Version 2.0, January 2004
                        http://www.apache.org/licenses/

   TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

   1. Definitions.

      "License" shall mean the terms and conditions for use, reproduction,
      and distribution as defined by Sections 1 through 9 of this document.

      "Licensor" shall mean the copyright owner or entity authorized by
      the copyright owner that is granting the License.

      "Legal Entity" shall mean the union of the acting entity and all
      other entities that control, are controlled by, or are under common
      control with that entity. For the purposes of this definition,
      "control" means (i) the power, direct or indirect, to cause the
      direction or management of such entity, whether by contract or
      otherwise, or (ii) ownership of fifty percent (50%) or more of the
      outstanding shares, or (iii) beneficial ownership of such entity.

      "You" (or "Your") shall mean an individual or Legal Entity
      exercising permissions granted by this License.

      "Source" form shall mean the preferred form for making modifications,
      including but not limited to software source code, documentation
      source, and configuration files.

      "Object" form shall mean any form resulting from mechanical
      transformation or translation of a Source form, including but
      not limited to compiled object code, generated documentation,
      and conversions to other media types.

      "Work" shall mean the work of authorship, whether in Source or
      Object form, made available under the License, as indicated by a
      copyright notice that is included in or attached to the work
      (an example is provided in the Appendix below).

      "Derivative Works" shall mean any work, whether in Source or Object
      form, that is based on (or derived from) the Work and for which the
      editorial revisions, annotations, elaborations, or other modifications
      represent, as a whole, an original work of authorship. For the purposes
      of this License, Derivative Works shall not include works that remain
      separable from, or merely link (or bind by name) to the interfaces of,
      the Work and Derivative Works thereof.

      "Contribution" shall mean any work of authorship, including
      the original version of the Work and any modifications or additions
      to that Work or Derivative Works thereof, that is intentionally
      submitted to Licensor for inclusion in the Work by the copyright owner
      or by an individual or Legal Entity authorized to submit on behalf of
      the copyright owner. For the purposes of this definition, "submitted"
      means any form of electronic, verbal, or written communication sent
      to the Licensor or its representatives, including but not limited to
      communication on electronic mailing lists, source code control systems,
      and issue tracking systems that are managed by, or on behalf of, the
      Licensor for the purpose of discussing and improving the Work, but
      excluding communication that is conspicuously marked or otherwise
      designated in writing by the copyright owner as "Not a Contribution."

      "Contributor" shall mean Licensor and any individual or Legal Entity
      on behalf of whom a Contribution has been received by Licensor and
      subsequently incorporated within the Work.

   2. Grant of Copyright License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      copyright license to reproduce, prepare Derivative Works of,
      publicly display, publicly perform, sublicense, and distribute the
      Work and such Derivative Works in Source or Object form.

   3. Grant of Patent License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      (except as stated in this section) patent license to make, have made,
      use, offer to sell, sell, import, and otherwise transfer the Work,
      where such license applies only to those patent claims licensable
      by such Contributor that are necessarily infringed by their
      Contribution(s) alone or by combination of their Contribution(s)
      with the Work to which such Contribution(s) was submitted. If You
      institute patent litigation against any entity (including a
      cross-claim or counterclaim in a lawsuit) alleging that the Work
      or a Contribution incorporated within the Work constitutes direct
      or contributory patent infringement, then any patent licenses
      granted to You under this License for that Work shall terminate
      as of the date such litigation is filed.

   4. Redistribution. You may reproduce and distribute copies of the
      Work or Derivative Works thereof in any medium, with or without
      modifications, and in Source or Object form, provided that You
      meet the following conditions:

      (a) You must give any other recipients of the Work or
          Derivative Works a copy of this License; and

      (b) You must cause any modified files to carry prominent notices
          stating that You changed the files; and

      (c) You must retain, in the Source form of any Derivative Works
          that You distribute, all copyright, patent, trademark, and
          attribution notices from the Source form of the Work,
          excluding those notices that do not pertain to any part of
          the Derivative Works; and

      (d) If the Work includes a "NOTICE" text file as part of its
          distribution, then any Derivative Works that You distribute must
          include a readable copy of the attribution notices contained
          within such NOTICE file, excluding those notices that do not
          pertain to any part of the Derivative Works, in at least one
          of the following places: within a NOTICE text file distributed
          as part of the Derivative Works; within the Source form or
          documentation, if provided along with the Derivative Works; or,
          within a display generated by the Derivative Works, if and
          wherever such third-party notices normally appear. The contents
          of the NOTICE file are for informational purposes only and
          do not modify the License. You may add Your own attribution
          notices within Derivative Works that You distribute, alongside
          or as an addendum to the NOTICE text from the Work, provided
          that such additional attribution notices cannot be construed
          as modifying the License.

      You may add Your own copyright statement to Your modifications and
      may provide additional or different license terms and conditions
      for use, reproduction, or distribution of Your modifications, or
      for any such Derivative Works as a whole, provided Your use,
      reproduction, and distribution of the Work otherwise complies with
      the conditions stated in this License.

   5. Submission of Contributions. Unless You explicitly state otherwise,
      any Contribution intentionally submitted for inclusion in the Work
      by You to the Licensor shall be under the terms and conditions of
      this License, without any additional terms or conditions.
      Notwithstanding the above, nothing herein shall supersede or modify
      the terms of any separate license agreement you may have executed
      with Licensor regarding such Contributions.

   6. Trademarks. This License does not grant permission to use the trade
      names, trademarks, service marks, or product names of the Licensor,
      except as required for reasonable and customary use in describing the
      origin of the Work and reproducing the content of the NOTICE file.

   7. Disclaimer of Warranty. Unless required by applicable law or
      agreed to in writing, Licensor provides the Work (and each
      Contributor provides its Contributions) on an "AS IS" BASIS,
      WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
      implied, including, without limitation, any warranties or conditions
      of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
      PARTICULAR PURPOSE. You are solely responsible for determining the
      appropriateness of using or redistributing the Work and assume any
      risks associated with Your exercise of permissions under this License.

   8. Limitation of Liability. In no event and under no legal theory,
      whether in tort (including negligence), contract, or otherwise,
      unless required by applicable law (such as deliberate and grossly
      negligent acts) or agreed to in writing, shall any Contributor be
      liable to You for damages, including any direct, indirect, special,
      incidental, or consequential damages of any character arising as a
      result of this License or out of the use or inability to use the
      Work (including but not limited to damages for loss of goodwill,
      work stoppage, computer failure or malfunction, or any and all
      other commercial damages or losses), even if such Contributor
      has been advised of the possibility of such damages.

   9. Accepting Warranty or Additional Liability. While redistributing
      the Work or Derivative Works thereof, You may choose to offer,
      and charge a fee for, acceptance of support, warranty, indemnity,
      or other liability obligations and/or rights consistent with this
      License. However, in accepting such obligations, You may act only
      on Your own behalf and on Your sole responsibility, not on behalf
      of any other Contributor, and only if You agree to indemnify,
      defend, and hold each Contributor harmless for any liability
      incurred by, or claims asserted against, such Contributor by reason
      of your accepting any such warranty or additional liability.

   END OF TERMS AND CONDITIONS

   APPENDIX: How to apply the Apache License to your work.

      To apply the Apache License to your work, attach the following
      boilerplate notice, with the fields enclosed by brackets "[]"
      replaced with your own identifying information. (Don't include
      the brackets!)  The text should be enclosed in the appropriate
      comment syntax for the file format. We also recommend that a
      file or class name and description of purpose be included on the
      same "printed page" as the copyright notice for easier
      identification within third-party archives.

   Copyright 2011 Google Inc.

   Licensed under the Apache License, Version 2.0 (the "License");
   you may not use this file except in compliance with the License.
   You may obtain a copy of the License at

       http://www.apache.org/licenses/LICENSE-2.0

   Unless required by applicable law or agreed to in writing, software
   distributed under the License is distributed on an "AS IS" BASIS,
   WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
   See the License for the specific language governing permissions and
   limitations under the License.
```

### Dual-licensed `MIT OR Apache-2.0` (MIT elected)

The **344** crates below offer `MIT OR Apache-2.0` (or one of its legacy spellings, `MIT/Apache-2.0`, `Apache-2.0/MIT`).  r9 elects MIT.  The **Licence files** column records what the published package ships: `MIT`, `APACHE`, `MIT+APACHE`, another label, or `none`.  The MIT licence text is reproduced under **Required licence texts**.

| Crate | Version | Checksum | Licence files | Scope | NOTICE |
|---|---|---|---|---|---|
| `aarch64-cpu` | 11.2.0 | `44171e22925ec72b63d86747bc3655c7849a5b8d865c980222128839f45ac034` | APACHE+MIT | kernel | none |
| `aead` | 0.6.1 | `1973cfbc1a2daf9cf550e74e1f088c28e7f7d8c1e1418fb6c9dc5184b7e84c99` | APACHE+MIT | std | none |
| `aes` | 0.9.4 | `fc0fc36d7440d015b45468ba08a21e80e056ebbd014c611c6298bb7503e04bd1` | APACHE+MIT | std | none |
| `aes-gcm` | 0.11.1 | `7f2b8006a0c83f52b62ba44a97b58bf76fe2f70a329e588f67f89691d93d498f` | APACHE+MIT | std | none |
| `ahash` | 0.8.17 | `ee2b2e91eb5db869ce567ad25f44ac14e1e3d1017d9866214b4314c108909860` | APACHE+MIT | tools | none |
| `allocator-api2` | 0.2.22 | `57b212daf2e827b1ccdd778b7eb48ba433e58cb0e4f27b43cd6b7a608425a014` | APACHE+MIT | std+tools | none |
| `android-activity` | 0.6.1 | `0f2a1bb052857d5dd49572219344a7332b31b76405648eabac5bc68978251bcd` | APACHE+MIT | tools | none |
| `android_system_properties` | 0.1.7 | `204ddd8b860c1ff4b89d3cef1d23180caa4d0c34d34c9c2b009bc441ffb94d0f` | APACHE+MIT | tools | none |
| `anstream` | 0.6.20 | `3ae563653d1938f79b1ab1b5e668c87c76a9930414574a6583a7b7e11a8e6192` | APACHE+MIT | kernel | none |
| `anstyle` | 1.0.11 | `862ed96ca487e809f1c8e5a8447f6ee2cf102f846893800b20cebdf541fc6bbd` | APACHE+MIT | kernel | none |
| `anstyle-parse` | 0.2.7 | `4e7644824f0aa2c7b9384579234ef10eb7efb6a0deb83f9630a49594dd9c15c2` | APACHE+MIT | kernel | none |
| `anstyle-query` | 1.1.4 | `9e231f6134f61b71076a3eab506c379d4f36122f2af15a9ff04415ea4c3339e2` | APACHE+MIT | kernel | none |
| `anstyle-wincon` | 3.0.10 | `3e0633414522a32ffaac8ac6cc8f748e090c5717661fddeea04219e2344f5f2a` | APACHE+MIT | kernel | none |
| `arbitrary` | 1.5.0 | `3bc62ac97cc33321f50863d514c3bc38a453947a8f9e781137e47c7401020aed` | APACHE+MIT | std | none |
| `argon2` | 0.6.0 | `134c52ddac6d63c576bef8168db10c83c49c26444ecbc68060fef078925a901c` | APACHE+MIT | std+tools | none |
| `arrayvec` | 0.7.8 | `d3fb67a6e08acf24fdeccbac2cb6ac4305825bd1f117462e0e6f2f193345ad56` | APACHE+MIT | kernel | none |
| `arrayvec` | 0.7.9 | `47a64a0fd06e123e9e3cf3ad01432af17dcab8185e8023edcf184fe696f9675d` | APACHE+MIT | std+tools | none |
| `as-raw-xcb-connection` | 1.0.1 | `175571dd1d178ced59193a6fc02dde1b972eb0bc56c892cde9beeceac5bf0f6b` | APACHE+MIT | tools | none |
| `ash` | 0.38.0+1.3.281 | `0bb44936d800fea8f016d7f2311c6a4f97aebd5dc86f09906139ec848cf3a46f` | APACHE+MIT | tools | none |
| `atomic-waker` | 1.1.2 | `1505bd5d3d116872e7271a6d4e16d81d0c8570876c8de68093a09ac269d8aac0` | APACHE+MIT | tools | none |
| `autocfg` | 1.1.0 | `d468802bab17cbc0cc575e9b053f41e72aa36bfa6b7f55e3529ffa43161b97fa` | APACHE+MIT | xtask | none |
| `autocfg` | 1.5.1 | `f2032f911046de80f0a198e0901378627c33f59ea0ac00e363d481118bd70a53` | APACHE+MIT | std+tools | none |
| `autocfg` | 1.5.2 | `107d767ae7f210ff0fc54d5c3a5b82d419af40bac5d038cc0a8a85c1c9720d0c` | APACHE+MIT | kernel+std | none |
| `base16ct` | 1.0.0 | `fd307490d624467aa6f74b0eabb77633d1f758a7b25f12bceb0b22e08d9726f6` | APACHE+MIT | std | none |
| `base64ct` | 1.8.3 | `2af50177e190e07a26ab74f8b1efbfe2ef87da2116221318cb1c2e82baf7de06` | APACHE+MIT | std+tools | none |
| `bit-set` | 0.8.0 | `08807e080ed7f9d5433fa9b275196cfc35414f66a0c79d864dc51a0d825231a3` | APACHE+MIT | tools | none |
| `bit-vec` | 0.8.0 | `5e764a1d40d510daf35e07be9eb06e75770908c27d411ee6c92109c9840eaaf7` | APACHE+MIT | tools | none |
| `bit_field` | 0.10.3 | `1e4b40c7323adcfc0a41c4b88143ed58346ff65a288fc144329c5c45e05d70c6` | APACHE+MIT | kernel | none |
| `bitflags` | 1.3.2 | `bef38d45163c2f1dde094a7dfd33ccf595c92905c8f8f4fdc18d06fb1037718a` | APACHE+MIT | kernel+std+tools+xtask | none |
| `bitflags` | 2.13.2 | `3ded4057c258ba199e2d26386d3af3780957ecaee6c4ef4041c6b4b8b97c0b06` | APACHE+MIT | std+tools | none |
| `bitflags` | 2.9.4 | `2261d10cca569e4643e526d8dc2e62e433cc8aba21ab764233731f8d369bf394` | APACHE+MIT | kernel | none |
| `blake2` | 0.11.0 | `5b5d4d889834ee8ecfc0f8426ad30faf7cdcb10f741a8e6d7224d95325479f6f` | APACHE+MIT | std+tools | none |
| `block-buffer` | 0.10.4 | `3078c7629b62d3f0439517fa394996acacc5cbc91c5a20d8c658e77abd503a71` | APACHE+MIT | kernel+std+tools | none |
| `block-buffer` | 0.12.1 | `d2f6c7dbe95a6ed67ad9f18e57daf93a2f034c524b99fd2b76d18fdfeb6660aa` | APACHE+MIT | kernel | none |
| `block-buffer` | 0.12.2 | `b0f73270c90b44a606fe795a9343b4dcdde2ba004e100a2657480afc6c70dfd7` | APACHE+MIT | std+tools | none |
| `block-buffer` | 0.12.3 | `43e7eabd7bc4da18c621ff9b7b3c6709f373bc4894616cdc37a72d4cf98b5e88` | APACHE+MIT | std+tools | none |
| `bumpalo` | 3.20.4 | `87a0cf66fd1eb2fb7b822cb78370d82303750809bc6ba855f3f58e517d3238db` | APACHE+MIT | std+tools | none |
| `bzip2` | 0.6.1 | `f3a53fac24f34a81bc9954b5d6cfce0c21e18ec6959f44f56e8e90e4bb7c346c` | APACHE+MIT | std | none |
| `cc` | 1.11.3 | `02f0e023adb368345ce0ca6cdfc0f24a06554468d0e8503e14a0841de79bfa69` | APACHE+MIT | kernel | none |
| `cc` | 1.13.0 | `53b4e5299ae8fd0d9e848f3efafd5b4feed729b8c731df9d62375cb1efdc3f4e` | APACHE+MIT | std | none |
| `cc` | 1.14.0 | `e2c83b047f9bcb5587644e37662f4d130495e397921920a78a9f7508bb9f9fc9` | APACHE+MIT | std+tools | none |
| `cc` | 1.15.0 | `6bcc41d6ea6a5a81790848dd0b869637a838ca83a3947105d9d9e415cb25f915` | APACHE+MIT | std+tools | none |
| `cesu8` | 1.1.0 | `6d43a04d8753f35258c91f8ec639f792891f748a1edbd759cf1dcea3382ad83c` | none | tools | none |
| `cfg-if` | 1.0.5 | `4e7648175b45a9a48536d676f68d918270699102aa8dab5496df06904c914600` | APACHE+MIT | kernel+std+tools | none |
| `chacha20` | 0.10.2 | `65c35e4b699c7e15ccbe7ee35c005e4fc0a278d22238a2857e6ce2dadeda1b06` | APACHE+MIT | kernel+std+tools | none |
| `chacha20poly1305` | 0.11.0 | `9b89e1c441e926b9c82a8d023f6e1b7ae0adcfaa7d621814e4d60789bac751cb` | APACHE+MIT | std | none |
| `cipher` | 0.5.2 | `e8cf2a2c93cd704877c0858356ed03480ff301ee950b43f1cbe4573b088bfa6c` | APACHE+MIT | kernel+std+tools | none |
| `clap` | 3.1.18 | `d2dbdf4bdacb33466e854ce889eee8dfd5729abf7ccd7664d0a2d60cd384440b` | APACHE+MIT | xtask | none |
| `clap` | 4.5.48 | `e2134bb3ea021b78629caa971416385309e0131b351b25e01dc16fb54e1b5fae` | APACHE+MIT | kernel | none |
| `clap_builder` | 4.5.48 | `c2ba64afa3c0a6df7fa517765e31314e983f51dda798ffba27b988194fb65dc9` | APACHE+MIT | kernel | none |
| `clap_derive` | 4.5.47 | `bbfd7eae0b0f1a6e63d4b13c9c478de77c2eb546fba158ad50b4203dc24b9f9c` | APACHE+MIT | kernel | none |
| `clap_lex` | 0.2.0 | `a37c35f1112dad5e6e0b1adaff798507497a18fceeb30cceb3bae7d1427b9213` | APACHE+MIT | xtask | none |
| `clap_lex` | 0.7.5 | `b94f61472cee1439c0b966b47e3aca9ae07e45d070759512cd390ea2bebc6675` | APACHE+MIT | kernel | none |
| `cmov` | 0.5.4 | `0c9ea0ac24bc397ab3c98583a3c9ba74fa56b09a4449bbe172b9b1ddb016027a` | APACHE+MIT | kernel+std+tools | none |
| `colorchoice` | 1.0.4 | `b05b61dc5112cbb17e4b6cd61790d9845d13888356391624cbe7e41efeac1e75` | APACHE+MIT | kernel | none |
| `concurrent-queue` | 2.5.0 | `4ca0197aee26d1ae37445ee532fefce43251d24cc7c166799f4d46817f1d3973` | APACHE+MIT | tools | none |
| `const-oid` | 0.10.3 | `be95d4a884358a21a199689323c29e9256b4a1b315e22f183d155422041d3a9a` | APACHE+MIT | std | none |
| `core-foundation` | 0.9.4 | `91e195e091a93c46f7102ec7818a2aa394e1e1771c3ab4825963fa03e45afb8f` | APACHE+MIT | tools | none |
| `core-foundation-sys` | 0.8.7 | `773648b94d0e5d620f64f280777445740e61fe701025087ec8b57f45c791888b` | APACHE+MIT | tools | none |
| `core-graphics` | 0.23.2 | `c07782be35f9e1140080c6b96f0d44b739e2278479f64e02fdab4e32dfd8b081` | APACHE+MIT | tools | none |
| `core-graphics-types` | 0.1.3 | `45390e6114f68f718cc7a830514a96f903cccd70d02a8f6d9f643ac4ba45afaf` | APACHE+MIT | tools | none |
| `core_detect` | 1.0.0 | `7f8f80099a98041a3d1622845c271458a2d73e688351bf3cb999266764b81d48` | APACHE+MIT | std | none |
| `countme` | 3.0.1 | `7704b5fdd17b18ae31c4c1da5a2e0305a2bf17b5249300a9ee9ed7b72114c636` | APACHE+MIT | kernel+std+tools | none |
| `cpubits` | 0.1.1 | `15b85f9c39137c3a891689859392b1bd49812121d0d61c9caf00d46ed5ce06ae` | APACHE+MIT | std | none |
| `cpufeatures` | 0.2.17 | `59ed5838eebb26a2bb2e58f6d5b5316989ae9d08bab10e0e6d103e656d1b0280` | APACHE+MIT | kernel+std+tools | none |
| `cpufeatures` | 0.3.1 | `5ca28b0ae3115b884660db4118d803791fd6756b6e88f39c0f3f7859060d7566` | APACHE+MIT | kernel+std | none |
| `cpufeatures` | 0.3.2 | `792875f53bfca91efff5671af88fdc4e2522c9f2252002f23045316c3aaaba4f` | APACHE+MIT | std+tools | none |
| `crc32fast` | 1.5.6 | `fd9ae8fcb3ea71b0b26338b4ffb13006bb175de8fd07921089a906ce7e5e6945` | APACHE+MIT | std | none |
| `crossbeam-utils` | 0.8.23 | `a31eee39dddec8330830986fcd7625edb5a24ec90ea038215273bbc3adb08ac6` | APACHE+MIT | std+tools | none |
| `crypto-bigint` | 0.7.12 | `c20ddcb723ddbfd26159cd407e040dcfd3b07b1021a0d9548a8a63d3bdd47ddd` | APACHE+MIT | std | none |
| `crypto-common` | 0.1.7 | `78c8292055d1c1df0cce5d180393dc8cce0abec0a7102adb6c7b1eef6016d60a` | APACHE+MIT | kernel+std+tools | none |
| `crypto-common` | 0.2.2 | `ce6e4c961d6cd6c9a86db418387425e8bdeaf05b3c8bc1411e6dca4c252f1453` | APACHE+MIT | kernel+std+tools | none |
| `crypto-primes` | 0.7.2 | `3633a51a39c69ebbaa4feaa694bd83d241e4093901c84a0963b19d9bb3f0cf8f` | APACHE+MIT | std | none |
| `ctr` | 0.10.1 | `baaca1c4b237092596f64d571e9db6ce4109c4ef9742e27590f1709594461f21` | APACHE+MIT | std | none |
| `ctutils` | 0.4.8 | `261af4dc7a06ea8a527a8717d8cbba3417530d6ea14e1edb3de6b67806be474f` | APACHE+MIT | kernel | none |
| `ctutils` | 0.4.9 | `46e5308b8efe0682b61acf9a49226e64aadfad52dfe9d6e21566550b0bc3ae13` | APACHE+MIT | std+tools | none |
| `curve25519-dalek-derive` | 0.1.1 | `f46882e17999c6cc590af592290432be3bce0428cb0d5f8b6715e4dc7b383eb3` | APACHE+MIT | kernel+std+tools | none |
| `defmt` | 1.2.0 | `e4a0795ac740cb54d7b3775c9c17345f6aaecf884c01733b39d6017738e0e3e1` | APACHE+MIT | kernel+std+tools | none |
| `defmt-macros` | 1.2.0 | `840bb056bd99c495c9188198a258ab787c79f306d864db3e6e8451442d6d8366` | APACHE+MIT | kernel+std+tools | none |
| `defmt-parser` | 1.1.0 | `71958f69fb2de856c5dd51ac9377e986ca1aa5919f931bf5395a807277f889a0` | APACHE+MIT | kernel+std+tools | none |
| `der` | 0.8.3 | `6a996a108feb8b427a6e12fcf6af4aa83409b79d72c15337d7741368131ee004` | APACHE+MIT | std | none |
| `derive_arbitrary` | 1.5.0 | `1b034bd7d5f032402a2479444dcc6f74e36a03f31854d41680fb240ef682a1ac` | APACHE+MIT | std | none |
| `digest` | 0.10.7 | `9ed9a281f7bc9b7576e61468ba615a66a5c8cfdff42420a70aa82701a3b1e292` | APACHE+MIT | kernel+std+tools | none |
| `digest` | 0.11.3 | `f1dd6dbb5841937940781866fa1281a1ff7bd3bf827091440879f9994983d5c2` | APACHE+MIT | kernel+std+tools | none |
| `document-features` | 0.2.12 | `d4b8a88685455ed29a21542a33abd9cb6510b6b129abadabdcef0f4c55bc8f61` | APACHE+MIT | tools | none |
| `downcast-rs` | 1.2.1 | `75b325c5dbd37f80359721ad39aca5a29fb04c89279657cffdda8736d0c0b9d2` | APACHE+MIT | tools | none |
| `ecdsa` | 0.17.1 | `b31635845eb6b8be1cc614f7362b617641f5cac177e88da15cc759461c832d53` | APACHE+MIT | std | none |
| `ed25519` | 2.2.3 | `115531babc129696a58c64a4fef0a8bf9e9698629fb97e9e40767d235cfbcd53` | APACHE+MIT | kernel+std+tools | none |
| `ed25519` | 3.0.0 | `29fcf32e6c73d1079f83ab4d782de2d81620346a5f38c6237a86a22f8368980a` | APACHE+MIT | std | none |
| `elliptic-curve` | 0.14.3 | `900f37e7e18d74a2347389af6cd69e3a30d5cc9e697f40004865679aa75e9c7c` | APACHE+MIT | std | none |
| `encodify` | 1.0.3 | `ab7f638cb35e10aa08efd439d11ddcbeef7d52dd987c4956a6ff2cc1061020f3` | none | std | none |
| `equivalent` | 1.0.2 | `877a4ace8713b0bcf2a4e7eec82529c029f1d0619886d18145fea96c3ffe5c0f` | APACHE+MIT | kernel | none |
| `equivalent` | 1.0.3 | `00d174d5400e5e8fd687ad1049e2f578285fa914201b1af7e8b112a4546bd826` | APACHE+MIT | std+tools | none |
| `errno` | 0.3.15 | `e35d6e78f4cebb90e51d543db8fe41528851d6deeef6ef21ebd4bfdc1e784776` | APACHE+MIT | std+tools | none |
| `etherparse` | 0.21.1 | `c78ea1640fbca18d7d2c7459be6db63705ca8cce8a18be4045f4ad7a1e7c4311` | none | std | none |
| `fdeflate` | 0.3.7 | `1e6853b52649d4ac5c0bd02320cddc5ba956bdb407c4b75a2c6b75bf51500f8c` | APACHE+MIT | std | none |
| `ff` | 0.14.0 | `a1f686ab92a9fb0eaf188f6c6c87b89490baa6fdb0db4544ba4dc47f7942489f` | APACHE+MIT | std | none |
| `find-msvc-tools` | 0.1.15 | `1c66915cc5391097de7a2b0b972e8505aa33c0df401fd3a6811dbdb32881ba48` | APACHE+MIT | kernel | none |
| `find-msvc-tools` | 0.1.17 | `f35b0b9b788e7109a8eb0607f5c8a13495edee3ef8e246f60f0664a7cd25b277` | APACHE+MIT | std | none |
| `find-msvc-tools` | 0.1.18 | `4bdf85a5bc8b49a7a104626cda0d7687a65acf630529b5486b88f92a0d1160c1` | APACHE+MIT | std+tools | none |
| `flate2` | 1.1.11 | `626d4928326b646e70f65ed36fc7cf9f206bdb68a0019ee7c6b4709da4e084c4` | APACHE+MIT | std | none |
| `fnv` | 1.0.7 | `3f9eec918d3f24069decb9af1554cad7c880e2da24a9afd88aca000531ab82c1` | APACHE+MIT | std | none |
| `foreign-types` | 0.5.0 | `d737d9aa519fb7b749cbc3b962edcf310a8dd1f4b67c91c4f83975dbdd17d965` | APACHE+MIT | tools | none |
| `foreign-types-macros` | 0.2.4 | `ea5190182e6915eb873ddbc16e23b711b6eb1f9c00a0d0a3a91b5f6228475225` | APACHE+MIT | tools | none |
| `foreign-types-shared` | 0.3.1 | `aa9a19cbb55df58761df49b23516a86d432839add4af60fc256da840f66ed35b` | APACHE+MIT | tools | none |
| `futures-core` | 0.3.34 | `92d699e522242e69e3003b94ecc1f960f3a5e015aa7c5d7486e65ad01dd94f5e` | APACHE+MIT | std+tools | none |
| `futures-task` | 0.3.34 | `cd417de3d1d015fc3bfd2b1ea46dfc7bab72ef86f1cc7cc9c78e728b34a6d1fd` | APACHE+MIT | std+tools | none |
| `futures-util` | 0.3.34 | `0d50a92467f8ba5dd6e3ee5d4bd04d73ab2e4e1c44474a0674821dfce14b79bc` | APACHE+MIT | std+tools | none |
| `g2gen` | 1.2.2 | `c5a7e0eb46f83a20260b850117d204366674e85d3a908d90865c78df9a6b1dfc` | APACHE+MIT | std+tools | none |
| `g2p` | 1.2.2 | `539e2644c030d3bf4cd208cb842d2ce2f80e82e6e8472390bcef83ceba0d80ad` | APACHE+MIT | std+tools | none |
| `g2poly` | 1.2.2 | `312d2295c7302019c395cfb90dacd00a82a2eabd700429bba9c7a3f38dbbe11b` | APACHE+MIT | std+tools | none |
| `getrandom` | 0.2.17 | `ff2abc00be7fca6ebc474524697ae276ad847ad0a6b3faa4bcb027e9a4614ad0` | APACHE+MIT | std | none |
| `getrandom` | 0.3.4 | `899def5c37c4fd7b2664648c28120ecec138e4d395b459e5ca34f9cce2dd77fd` | APACHE+MIT | tools | none |
| `getrandom` | 0.4.4 | `5f75376cdd048a779756122d303fbc591883b726d51683b0d6f681990d188f3f` | APACHE+MIT | tools | none |
| `ghash` | 0.6.0 | `2eecf2d5dc9b66b732b97707a0210906b1d30523eb773193ab777c0c84b3e8d5` | APACHE+MIT | std | none |
| `gif` | 0.14.2 | `ee8cfcc411d9adbbaba82fb72661cc1bcca13e8bba98b364e62b2dba8f960159` | APACHE+MIT | std | none |
| `gpu-alloc` | 0.6.2 | `45cf04b2726f02df5508c6de726acdc90cdf97ac771a9a0ffd8ba10a6e696bf9` | none | tools | none |
| `gpu-alloc-types` | 0.3.1 | `b2bbed164dd10ed526c2e4fe3e721ca4a71c61730e5aafac6844b417b3227058` | none | tools | none |
| `gpu-descriptor` | 0.3.2 | `b89c83349105e3732062a895becfc71a8f921bb71ecbbdd8ff99263e3b53a0ca` | none | tools | none |
| `gpu-descriptor-types` | 0.2.0 | `fdf242682df893b86f33a73828fb09ca4b2d3bb6cc95249707fc684d27484b91` | none | tools | none |
| `group` | 0.14.0 | `7fd1a1c7a5206c5b7a3f5a0d7ccd3ff85d0c8f5133d62a02680255b0004af5f4` | APACHE+MIT | std | none |
| `hash32` | 0.3.1 | `47d60b12902ba28e2730cd37e95b8c9223af2808df9e902d4df49588d1470606` | APACHE+MIT | kernel+std+tools | none |
| `hashbrown` | 0.11.2 | `ab5ef0d4909ef3724cc8cce6ccc8572c5c817592e9285f5464f8e86f8bd3726e` | APACHE+MIT | xtask | none |
| `hashbrown` | 0.14.5 | `e5274423e17b7c9fc20b6e7e208532f9b19825d82dfd615708b70edd83df41f1` | APACHE+MIT | kernel+std+tools | none |
| `hashbrown` | 0.15.5 | `9229cfe53dfd69f0609a49f65461bd93001ea1ef889cd5529dd176593f5338a1` | APACHE+MIT | std+tools | none |
| `hashbrown` | 0.16.0 | `5419bdc4f6a9207fbeba6d11b604d481addf78ecd10c11ad51e76c2f6482748d` | APACHE+MIT | kernel | none |
| `hashbrown` | 0.17.2 | `735eaa21a6a5ffb2e84362faaeb90c05ba8e19797ca30428478cb6ea3a4921bc` | APACHE+MIT | std+tools | none |
| `hashify` | 0.2.9 | `dd1246c0e5493286aeb2dde35b1f4eb9c4ce00e628641210a5e553fc001a1f26` | none | std | none |
| `heapless` | 0.9.3 | `25ba4bd83f9415b58b4ed8dc5714c76e626a105be4646c02630ad730ad3b5aa4` | APACHE+MIT | kernel | none |
| `heapless` | 0.9.4 | `411fdef4df93751117bd9ef8caa0e7f99c65dafec5bd84313eb8e2fdd75e32f2` | APACHE+MIT | std+tools | none |
| `heck` | 0.5.0 | `2304e00983f87ffb38b55b444b5e3b60a884b5d30c0fca7d82fe33449bbe55ea` | APACHE+MIT | kernel+tools | none |
| `hermit-abi` | 0.1.19 | `62b467343b94ba476dcb2500d242dadbb39557df889310ac77c5d99100aaac33` | APACHE+MIT | xtask | none |
| `hermit-abi` | 0.5.3 | `e17592d60ebacc7d5e169f4663c5f84f9161cc90328abcfe8456f41e4dfcb284` | APACHE+MIT | tools | none |
| `hkdf` | 0.13.0 | `4aaa26c720c68b866f2c96ef5c1264b3e6f473fe5d4ce61cd44bbe913e553018` | APACHE+MIT | kernel+std+tools | none |
| `hmac` | 0.13.0 | `6303bc9732ae41b04cb554b844a762b4115a61bfaa81e3e83050991eeb56863f` | APACHE+MIT | kernel+std+tools | none |
| `httparse` | 1.10.1 | `6dbf3de79e51f3d586ab4cb9d5c3e2c14aa28ed23d180cf89b4df0454a69cc87` | APACHE+MIT | std | none |
| `hybrid-array` | 0.4.15 | `27f864f10dfb56725ce5ce5472bc52252c8f93a4ab86327122cebf62c5f59a17` | APACHE+MIT | kernel | none |
| `hybrid-array` | 0.4.16 | `bddab54b28b8a2c2c8b5c976a5a325b3f166910cf5b0f64f0a415e9317072a89` | APACHE+MIT | std+tools | none |
| `image` | 0.25.10 | `85ab80394333c02fe689eaf900ab500fbd0c2213da414687ebf995a65d5a6104` | APACHE+MIT | std | none |
| `indexmap` | 1.8.1 | `0f647032dfaa1f8b6dc29bd3edb7bbef4861b8b8007ebb118d6db284fd59f6ee` | APACHE+MIT | xtask | none |
| `indexmap` | 2.11.4 | `4b0f83760fb341a774ed326568e19f5a863af4a952def8c39f9ab92fd95b88e5` | APACHE+MIT | kernel | none |
| `indexmap` | 2.15.0 | `79f7d9f3c5adb32b20c91a75e49ba642d67cf8a0c3df7432e685f2bfefa14b78` | APACHE+MIT | std+tools | none |
| `inout` | 0.2.6 | `3a580c13f0ffc335ef42dd3f6b1a41b726051c5e1656d9a3aa6fddb3c5dfbbf9` | APACHE+MIT | kernel+std+tools | none |
| `is_terminal_polyfill` | 1.70.1 | `7943c866cc5cd64cbc25b2e01621d07fa8eb2a1a23160ee81ce38704e97b8ecf` | APACHE+MIT | kernel | none |
| `itoa` | 1.0.19 | `3bd1574e617a9a6c1f8f8181bd7e841e1f20e4277607ef28945765188d6284d4` | APACHE+MIT | std+tools | none |
| `jni` | 0.21.1 | `1a87aa2bb7d2af34197c04845522473242e1aa17c12f4935d5856491a7fb8c97` | APACHE+MIT | tools | none |
| `jni` | 0.22.4 | `5efd9a482cf3a427f00d6b35f14332adc7902ce91efb778580e180ff90fa3498` | none | tools | none |
| `jni-macros` | 0.22.4 | `a00109accc170f0bdb141fed3e393c565b6f5e072365c3bd58f5b062591560a3` | none | tools | none |
| `jni-sys` | 0.3.1 | `41a652e1f9b6e0275df1f15b32661cf0d4b78d4d87ddec5e0c3c20f097433258` | APACHE+MIT | tools | none |
| `jni-sys` | 0.4.1 | `c6377a88cb3910bee9b0fa88d4f42e1d2da8e79915598f65fb0c7ee14c878af2` | APACHE+MIT | tools | none |
| `jni-sys-macros` | 0.4.1 | `38c0b942f458fe50cdac086d2f946512305e5631e720728f2a61aabcd47a6264` | none | tools | none |
| `jobserver` | 0.1.35 | `1c00acbd29eabad4a2392fa0e921c874934dbbf4194312ad20f04a0ed67a3cb3` | APACHE+MIT | tools | none |
| `js-sys` | 0.3.107 | `8dc09d2154098bbf4ef54eab6b117a3c24cbbffe94046b16ee6d6d4510584d3a` | APACHE+MIT | std+tools | none |
| `khronos-egl` | 6.0.0 | `6aae1df220ece3c0ada96b8153459b67eebe9ae9212258bb0134ae60416fdf76` | APACHE+MIT | tools | none |
| `libc` | 0.2.126 | `349d5a591cd28b49e1d1037471617a32ddcda5731b99419008085f72d5a53836` | APACHE+MIT | xtask | none |
| `libc` | 0.2.191 | `65cd87c9a6d60536580b316ad985726104730a5151c99845f2490428ef91240a` | APACHE+MIT | kernel+std+tools | none |
| `litrs` | 1.1.0 | `02b614978e47ce529faee66579f2b2fe19c94aa96d910a6a9a8043b2b02d8175` | APACHE+MIT | tools | none |
| `lock_api` | 0.4.14 | `224399e74b87b5f3557511d98dff8b14089b3dadafcab6bb93eab67d3aace965` | APACHE+MIT | tools | none |
| `log` | 0.4.35 | `5d15f86d12da44cd8d4ec3c73984537eb7f4cadcb9776a575a0a8a05ca11005c` | APACHE+MIT | std+tools | none |
| `mail-builder` | 2.0.1 | `aca3ad941e4c466402151719d6b4cea4bdfcb212b11e5970afa75e7d28c6502a` | none | std | none |
| `mail-parser` | 0.11.9 | `4ec00bda90c6e645a54506c630c2820cd6b1890cfd2b0a169b50f74b2b8c7c86` | none | std | none |
| `md-5` | 0.10.6 | `d89e7ee0cfbedfc4da3340218492196241d89eefb6dab27de5df917a6d2e78cf` | APACHE+MIT | std | none |
| `memmap2` | 0.9.12 | `6b0ca1155a9ecc25aa12e8313a119f32edf0255fea2f44839c4ac0a12b2ac157` | APACHE+MIT | tools | none |
| `metal` | 0.31.0 | `f569fb946490b5743ad69813cb19629130ce9374034abe31614a36402d18f99e` | APACHE+MIT | tools | none |
| `multiversion_no_op` | 1.0.0 | `743fb55ba31b18fb1ecef6bdc9aa2743314978ac084044301a7eee33fb99a20d` | APACHE+MIT | std | none |
| `naga` | 24.0.0 | `e380993072e52eef724eddfcde0ed013b0c023c3f0417336ed041aa9f076994e` | none | tools | none |
| `nanomp3` | 0.2.0 | `acd9a8d0592a17ee5211aae2f976e6dc2f6846135d1f49665b3f19a7afd23435` | APACHE+MIT | std | none |
| `nanomp3-core` | 0.2.0 | `63fa2238e662d3d3c1a71168b3278f23422cf9bf76f6943ee6b1c2581d74eb5c` | APACHE+MIT | std | none |
| `ndk` | 0.9.0 | `c3f42e7bbe13d351b6bead8286a43aac9534b82bd3cc43e47037f012ebfd62d4` | none | tools | none |
| `ndk-context` | 0.1.1 | `27b02d87554356db9e9a873add8782d4ea6e3e58ea071a9adb9a2e8ddb884a8b` | none | tools | none |
| `ndk-sys` | 0.5.0+25.2.9519653 | `8c196769dd60fd4f363e11d948139556a344e79d451aeb2fa2fd040738ef7691` | none | tools | none |
| `ndk-sys` | 0.6.0+11769913 | `ee6cda3051665f1fb8d9e08fc35c96d5a244fb1be711a03b71118828afc9a873` | none | tools | none |
| `num-bigint` | 0.4.8 | `c89e69e7e0f03bea5ef08013795c25018e101932225a656383bd384495ecc367` | APACHE+MIT | std | none |
| `num-integer` | 0.1.47 | `7ce2d95d4b3734dc35aa2f45e1aa22cd416814592a4f9d9205e11affd5b8e10b` | APACHE+MIT | std | none |
| `num-traits` | 0.2.19 | `071dfc062690e90b734c0b2273ce72ad0ffa95f0c74596bc250dcfd960262841` | APACHE+MIT | std+tools | none |
| `object` | 0.36.7 | `62948e14d923ea95ea2c7c86c71013138b66525b86bdc08d2dcc262bdb497b87` | APACHE+MIT | std | none |
| `once_cell` | 1.21.4 | `9f7c3e4beb33f85d45ae3e3a1792185706c8e16d043238c593331cc7cd313b50` | APACHE+MIT | std+tools | none |
| `once_cell_polyfill` | 1.70.1 | `a4895175b425cb1f87721b59f0f286c2092bd4af812243672510e1ac53e2e0ad` | APACHE+MIT | kernel | none |
| `os_str_bytes` | 6.1.0 | `21326818e99cfe6ce1e524c2a805c189a99b5ae555a35d19f9a284b427d86afa` | APACHE+MIT | xtask | none |
| `p256` | 0.14.0 | `d2c9239b2dbc807adbbe147e8cf72ea7450c3a0aabe62cb8e75ff4ec22e1f72a` | APACHE+MIT | std | none |
| `p384` | 0.14.0 | `d17b851e6b3e378ab4ecb07fa2ed23f4d15f075735f8fec9fa1e7bdce5f8301f` | APACHE+MIT | std | none |
| `parking_lot` | 0.12.5 | `93857453250e3077bd71ff98b6a65ea6621a19bb0f559a85248955ac12c45a1a` | APACHE+MIT | tools | none |
| `parking_lot_core` | 0.9.12 | `2621685985a2ebf1c516881c026032ac7deafcda1a2c9b7850dc81e3dfcb64c1` | APACHE+MIT | tools | none |
| `password-hash` | 0.6.1 | `aab41826031698d6ffcd9cff78ef56ef998e39dc7e5067cdfebe373842d4723b` | APACHE+MIT | std+tools | none |
| `paste` | 1.0.15 | `57c0d7b74b563b49d38dae00a0c37d4d6de9b432382b2892f0574ddcae73fd0a` | APACHE+MIT | std+tools | none |
| `pem-rfc7468` | 1.0.0 | `a6305423e0e7738146434843d1694d621cce767262b2a86910beab705e4493d9` | APACHE+MIT | std | none |
| `percent-encoding` | 2.3.2 | `9b4f627cb1b25917193a259e49bdad08f671f8d9708acfd5fe0a8c1455d87220` | APACHE+MIT | tools | none |
| `phc` | 0.6.1 | `44dc769b75f93afdddd8c7fa12d685292ddeff1e66f7f0f3a234cf1818afe892` | APACHE+MIT | std+tools | none |
| `pin-project` | 1.2.0 | `a6c2123f4708bbd422630a6dae7c03f678b1ce1f1c99e4c4b3beac69c8174cc9` | APACHE+MIT | tools | none |
| `pin-project-internal` | 1.2.0 | `358938fd6df944c1e44bb328b60fb275f13c804aac47ba26a1165d45a3f87756` | APACHE+MIT | tools | none |
| `pin-project-lite` | 0.2.19 | `f120c8d5021b34abd2f2ffd7ee96687cbcd6c54a3e68d86b6169f4a5cd480ffe` | APACHE+MIT | std+tools | none |
| `pkcs1` | 0.8.0 | `6250dd7321adbe93d12b750aee0ced159fd13e77f625edcdf1cb6f83cd99f650` | APACHE+MIT | std | none |
| `pkcs8` | 0.11.0 | `451913da69c775a56034ea8d9003d27ee8948e12443eae7c038ba100a4f21cb7` | APACHE+MIT | std | none |
| `pkg-config` | 0.3.34 | `f6b464fbc74e149a392436b17d523f769e057cb6877f6a5c4618bc6f11800548` | APACHE+MIT | tools | none |
| `plain` | 0.2.3 | `b4596b6d070b27117e987119b4dac604f3c58cfb0b191112e24771b2faeac1a6` | APACHE+MIT | tools | none |
| `platforms` | 3.12.0 | `9245c6e7c5a6bcdd7977fdf6d1e1c67f4cc2d0d58c041df0ea5940953033e6ca` | APACHE+MIT | kernel+std+tools | none |
| `png` | 0.18.1 | `60769b8b31b2a9f263dae2776c37b1b28ae246943cf719eb6946a1db05128a61` | APACHE+MIT | std | none |
| `polling` | 3.12.0 | `7ef68681b8567f8908e84dbaf3e0ca8d6200671d9c4b6b791b6ced20341465bb` | APACHE+MIT | tools | none |
| `pollster` | 0.4.0 | `2f3a9f18d041e6d0e102a0a46750538147e5e8992d3b4873aaafee2520b00ce3` | APACHE+MIT | tools | none |
| `poly1305` | 0.9.1 | `6e2d0073b297041425c7c3df6eb4792d598a15323fe63346852b092eca02904c` | APACHE+MIT | std | none |
| `polyval` | 0.7.3 | `f0fa31d631f2b2cb2a544d0aa321ce847a94764d701ca2becc411138b93d49cd` | APACHE+MIT | std | none |
| `primefield` | 0.14.0 | `c555a6e4eb7d4e158fcb028c835c3b8642206ddc279b5c6b202ef9a8bdb592f4` | APACHE+MIT | std | none |
| `primeorder` | 0.14.0 | `5c9f42978c78a00e3d68f69fc03e57a234debae69da4020a4fb588fcdcd07b06` | APACHE+MIT | std | none |
| `proc-macro-crate` | 3.5.0 | `e67ba7e9b2b56446f1d419b1d807906278ffa1a658a8a5d8a39dcb1f5a78614f` | APACHE+MIT | tools | none |
| `proc-macro2` | 1.0.101 | `89ae43fd86e4158d6db51ad8e2b80f313af9cc74f5c0e03ccb87de09998732de` | APACHE+MIT | kernel | none |
| `proc-macro2` | 1.0.107 | `985e7ec9bb745e6ce6535b544d84d6cd6f7ad8bd711c398938ae983b91a766d9` | APACHE+MIT | std+tools | none |
| `profiling` | 1.0.18 | `3d595e54a326bc53c1c197b32d295e14b169e3cfeaa8dc82b529f947fba6bcf5` | none | tools | none |
| `quote` | 1.0.40 | `1885c039570dc00dcb4ff087a89e185fd56bae234ddc7f056a945bf36467248d` | APACHE+MIT | kernel | none |
| `quote` | 1.0.47 | `1fbf4db142a473a8d80c26bbf18454ed458bf8d26c8219c331daecfdbd079001` | APACHE+MIT | std+tools | none |
| `rand_core` | 0.10.1 | `63b8176103e19a2643978565ca18b50549f6101881c443590420e4dc998a3c69` | APACHE+MIT | std | none |
| `rand_core` | 0.6.4 | `ec0be4795e2f6a28069bec0b5ff3e2ac9bafc99e6a9a7dc3547996c5c816922c` | APACHE+MIT | kernel+std+tools | none |
| `regex` | 1.13.2 | `9807af0e638c12e753aa1b4e601791bf2a8f71274023c8bbeec12fc149950857` | APACHE+MIT | std | none |
| `regex-automata` | 0.4.19 | `41d60ef07df457506a0a1a2073112eb4aae5733dbd2813c3da77d1b0fd441158` | APACHE+MIT | std | none |
| `regex-syntax` | 0.8.12 | `d902046e6a28a1e4c3cab97258a0ce11e994903f01c2d97a9447a0b3df85f4f6` | APACHE+MIT+UNICODE | std | none |
| `renderdoc-sys` | 1.1.0 | `19b30a45b0cd0bcca8037f3d0dc3421eaf95327a17cad11964fb8179b4fc4832` | APACHE+MIT | tools | none |
| `rfc6979` | 0.6.0 | `b4a459cddafb3fe76b31fd8f1108007566c40301feb64dc7b54656eb7388172b` | APACHE+MIT | std | none |
| `roaring` | 0.11.5 | `18bd8a37d17a58532776dcdf6041ce64929adca78e8489d5cacbafe99229d3e1` | APACHE+MIT | kernel | none |
| `rowan` | 0.15.19 | `a2441aaccb50f4267d4f0f58b21e0138e96a449f361ed57a2673a83c9bca0772` | APACHE+MIT | kernel+std+tools | none |
| `rqrr` | 0.8.0 | `48eaf9c75f2a8f231b09036c115a45a9845313f7faa6a39fa45a2a2bd06a27c7` | APACHE+MIT | std+tools | none |
| `rsa` | 0.10.0 | `23e77fd77e0dea28b3011fd62d15445b7de7959333b0276d930e03be0f755699` | APACHE+MIT | std | none |
| `rustc-demangle` | 0.1.27 | `b50b8869d9fc858ce7266cce0194bd74df58b9d0e3f6df3a9fc8eb470d95c09d` | APACHE+MIT | kernel | none |
| `rustc-hash` | 1.1.0 | `08d43f7aa6b08d49f382cde6a7982047c3426db949b1424bc4b7ec9ae12c6ce2` | APACHE+MIT | kernel+std+tools | none |
| `rustc_version` | 0.4.1 | `cfcb3a22ef46e85b45de6ee7e79d063319ebb6594faafcf1c225ea92ab6e9b92` | APACHE+MIT | kernel+std+tools | none |
| `rustls-pki-types` | 1.16.0 | `102f35f7de7b06d8c61f1cff6592f5253e0dea431c74867aad5dfd70f44663fb` | APACHE+MIT | std | none |
| `rustls-rustcrypto` | 0.1.0-pre.0 | `c2856ab13701744c79101d343f8cebb5164eec3aafcf3ee1867b5b6033587daa` | APACHE+MIT | std | none |
| `rustversion` | 1.0.22 | `b39cdef0fa800fc44525c84ccb54a029961a8215f9619753635a9c0d2538d46d` | APACHE+MIT | kernel | none |
| `rustversion` | 1.0.23 | `cf54715a573b99ac80df0bc206da022bcd442c974952c7b9720069370852e21f` | APACHE+MIT | std+tools | none |
| `scoped-tls` | 1.0.1 | `e1cf6437eb19a8f4a6cc0f7dca544973b0b78843adbfeb3683d1a94a0024a294` | APACHE+MIT | tools | none |
| `scopeguard` | 1.2.0 | `94143f37725109f92c262ed2cf5e59bce7498c01bcc1502d7b9afe439a4e9f49` | APACHE+MIT | std+tools | none |
| `sec1` | 0.8.1 | `d56d437c2f19203ce5f7122e507831de96f3d2d4d3be5af44a0b0a09d8a80e4d` | APACHE+MIT | std | none |
| `semver` | 1.0.28 | `8a7852d02fc848982e0c167ef163aaff9cd91dc640ba85e263cb1ce46fae51cd` | APACHE+MIT | kernel+std+tools | none |
| `seq-macro` | 0.3.6 | `1bc711410fbe7399f390ca1c3b60ad0f53f80e95c5eb935e52268a0e2cd49acc` | APACHE+MIT | kernel | none |
| `serde` | 1.0.225 | `fd6c24dee235d0da097043389623fb913daddf92c76e9f5a1db88607a0bcbd1d` | APACHE+MIT | kernel | none |
| `serde` | 1.0.230 | `8437a8b4601ee770ce0c773480d21c760ee62f8fd64acfa662c4ab70a984f7a9` | APACHE+MIT | std+tools | none |
| `serde_core` | 1.0.225 | `659356f9a0cb1e529b24c01e43ad2bdf520ec4ceaf83047b83ddcc2251f96383` | APACHE+MIT | kernel | none |
| `serde_core` | 1.0.230 | `10d1b8f4d9b0d838d1d99669695e4f1624eee663c864b8082bf19e9ee97d9d28` | APACHE+MIT | std+tools | none |
| `serde_derive` | 1.0.225 | `0ea936adf78b1f766949a4977b91d2f5595825bd6ec079aa9543ad2685fc4516` | APACHE+MIT | kernel | none |
| `serde_derive` | 1.0.230 | `b0ae7ca74a3d1f19b1f0505dd53c9be96d8f4b54175516764124da7422cfb85e` | APACHE+MIT | std+tools | none |
| `serde_json` | 1.0.157 | `debc07d7854b58dfc9e9b75c1ed833dbc8fa7e5a1458fc0c7e33d217567eb9cc` | APACHE+MIT | std+tools | none |
| `serde_spanned` | 1.0.2 | `5417783452c2be558477e104686f7de5dae53dba813c28435e0e70f82d9b04ee` | APACHE+MIT | kernel | none |
| `serdect` | 0.4.3 | `66cf8fedced2fcf12406bcb34223dffb92eaf34908ede12fed414c82b7f00b3e` | APACHE+MIT | std | none |
| `sha1` | 0.10.7 | `a978451301f4db1d02937a4ab3ccce137717b81826e79b7d49ffe3244a13c3b8` | APACHE+MIT | std+tools | none |
| `sha2` | 0.10.9 | `a7507d819769d01a365ab707794a4084392c824f54a7a6a7862f8c3d0892b283` | APACHE+MIT | kernel+std+tools | none |
| `sha2` | 0.11.1 | `47d7069beb7d6ac7b9acd1039986e73443f24234f41074da099d6f994ac9ad19` | APACHE+MIT | kernel+std+tools | none |
| `shlex` | 2.0.1 | `f8fadd59c855ef2080decdef8ff161eb6661b86933c9d82e5ba29dc602a55aba` | APACHE+MIT | kernel+std+tools | none |
| `signature` | 2.2.0 | `77549399552de45a898a580c1b41d445bf730df867cc44e6c0233bbc4b8329de` | APACHE+MIT | kernel+std+tools | none |
| `signature` | 3.0.0 | `28d567dcbaf0049cb8ac2608a76cd95ff9e4412e1899d389ee400918ca7537f5` | APACHE+MIT | std | none |
| `simd_cesu8` | 1.2.1 | `51d61a816cde498a2e06c57cadc42c3f2f149eadcaf9e18ab388d4190d683873` | APACHE+MIT | tools | none |
| `simdutf8` | 0.1.5 | `e3a9fe34e3e7a50316060351f37187a3f546bce95496156754b601a5fa71b76e` | APACHE+MIT | std+tools | none |
| `smallvec` | 1.16.6 | `3244542535d5de959d90ec55d1b5ff0fd2bb7b1310223907d5f11932847f7b59` | APACHE+MIT | tools | none |
| `smol_str` | 0.2.2 | `dd538fb6910ac1099850255cf94a94df6551fbdd602454387d0adb2d1ca6dead` | APACHE+MIT | tools | none |
| `spki` | 0.8.1 | `7ef958a98b9d5da290cfc78946e9f3e61e1e62a18db0d92cac0b83cc161491a9` | APACHE+MIT | std | none |
| `ssh-cipher` | 0.4.0 | `42f7ada35b05fb4161cf275217828f28a54a3969e6b9abcac53a7d2c3c2a3e19` | APACHE+MIT | std | none |
| `stable_deref_trait` | 1.2.1 | `6ce2be8dc25455e1f91df71bfa12ad37d7af1092ae736f3a6cd0e37bc7810596` | APACHE+MIT | kernel+std+tools | none |
| `static_assertions` | 1.1.0 | `a2eb9349b6444b326872e140eb1cf5e7c522154d69e7a0ffb0fb81c06b37543f` | APACHE+MIT | kernel+tools | none |
| `syn` | 1.0.109 | `72b64191b275b66ffe2469e8af2c1cfe3bafa67b529ead792a6d0160888b4237` | APACHE+MIT | kernel | none |
| `syn` | 2.0.106 | `ede7c438028d4436d71104916910f5bb611972c5cfd7f89b8300a8186e6fada6` | APACHE+MIT | kernel | none |
| `syn` | 2.0.119 | `872831b642d1a07999a962a351ed35b955ea2cfc8f3862091e2a240a84f17297` | APACHE+MIT | std+tools | none |
| `syn` | 3.0.10 | `4ae9ccbea3a7b0b09443036490c8f34a8b1b760fd345e5c0dae0aac718faea79` | APACHE+MIT | std+tools | none |
| `syn` | 3.0.9 | `d78c8dee4c7bf0e14673097256fed6142ce9d3b85a408189d07482442145823b` | APACHE+MIT | kernel | none |
| `text-size` | 1.1.1 | `f18aa187839b2bdb1ad2fa35ead8c4c2976b64e4363c386d45ac0f7ee85c9233` | APACHE+MIT | kernel+std+tools | none |
| `thiserror` | 1.0.69 | `b6aaf5339b578ea85b50e080feb250a3e8ae8cfcdff9a461c9ec2904bc923f52` | APACHE+MIT | tools | none |
| `thiserror` | 2.0.21 | `09e52cb86a36cede5cb101bf8908837b3e4c6e5e59fe7fd85c23fb56200d189e` | APACHE+MIT | kernel+std+tools | none |
| `thiserror-impl` | 1.0.69 | `4fee6c4efc90059e10f81e6d42c60a18f76588c3d74cb83a0b242a2b6c7504c1` | APACHE+MIT | tools | none |
| `thiserror-impl` | 2.0.21 | `fe5197923287db20a58125f0bc85c062f7f2c892de97b18c356f9efb14b28524` | APACHE+MIT | kernel+std+tools | none |
| `tock-registers` | 0.10.1 | `8d2d250f87fb3fb6f225c907cf54381509f47b40b74b1d1f12d2dccbc915bdfe` | APACHE+MIT | kernel | none |
| `toml` | 0.9.7 | `00e5e5d9bf2475ac9d4f0d9edab68cc573dc2fd644b0dba36b0c30a92dd9eaa0` | APACHE+MIT | kernel | none |
| `toml_datetime` | 0.7.2 | `32f1085dec27c2b6632b04c80b3bb1b4300d6495d1e129693bdda7d91e72eec1` | APACHE+MIT | kernel | none |
| `toml_datetime` | 1.1.3+spec-1.1.0 | `173f25c883cd2176a2d8212155638c0a60d484a9d84546d270866f40f56b6e49` | APACHE+MIT | tools | none |
| `toml_edit` | 0.25.21+spec-1.1.0 | `88497dab46de5bf343ec66b05c251e48c6213f3e9170c70a70a823f7abe886a4` | APACHE+MIT | tools | none |
| `toml_parser` | 1.0.3 | `4cf893c33be71572e0e9aa6dd15e6677937abd686b066eac3f8cd3531688a627` | APACHE+MIT | kernel | none |
| `toml_parser` | 1.1.7+spec-1.1.0 | `0bb28d6e049a9766c3bd91a8326e6179f5b132dec87906bb97018ef7a2f3431a` | APACHE+MIT | tools | none |
| `toml_writer` | 1.0.3 | `d163a63c116ce562a22cda521fcc4d79152e7aba014456fb5eb442f6d6a10109` | APACHE+MIT | kernel | none |
| `ttf-parser` | 0.25.1 | `d2df906b07856748fa3f6e0ad0cbaa047052d4a7dd609e231c4f72cee8c36f31` | APACHE+MIT | std | none |
| `typenum` | 1.20.1 | `b6f5e870be6c3b371b77fe0ee0bafb859fa4964b4404c27de1d380043c4dda20` | APACHE+MIT | kernel+std+tools | none |
| `unicode-segmentation` | 1.14.0 | `8d309bcbf7a8c8c9b320728bfe9b8c49c0f177e26fd5bff47528db4cb7df8ddc` | APACHE+MIT | tools | none |
| `unicode-width` | 0.1.14 | `7dd6e30e90baa6f72411720665d41d89b9a3d039dc45b8faea1ddd07f617f6af` | APACHE+MIT | tools | none |
| `unicode-xid` | 0.2.6 | `ebc1c04c71510c7f702b52b7c350734c9ff1295c464a03335b00bb84fc54f853` | APACHE+MIT | tools | none |
| `universal-hash` | 0.6.1 | `f4987bdc12753382e0bec4a65c50738ffaabc998b9cdd1f952fb5f39b0048a96` | APACHE+MIT | std | none |
| `utf8parse` | 0.2.2 | `06abde3611657adf66d383f00b093d7faecc7fa57071cce2578660c9f1010821` | APACHE+MIT | kernel | none |
| `uuid` | 1.29.3 | `3c14b15dffa2f4bd712103e857140aa04a4f2ff6e955c77d7eb8e53ee02a3b64` | APACHE+MIT | std | none |
| `version_check` | 0.9.5 | `0b928f33d975fc6ad9f86c8f283853ad26bdd5b10b7f1542aa2fa15e2289105a` | APACHE+MIT | kernel+std+tools | none |
| `vte` | 0.15.0 | `a5924018406ce0063cd67f8e008104968b74b563ee1b85dde3ed1f7cb87d3dbd` | APACHE+MIT | std | none |
| `wasm-bindgen` | 0.2.130 | `a0181c14ddd6c7b8b0b0132a5f1ea2f32be0d893cd3ea97b6e3b28886b8a3d1c` | APACHE+MIT | std+tools | none |
| `wasm-bindgen-futures` | 0.4.80 | `5e14e0327cb5368ad60ccb22d04a9827a693c95a926d8d125e9fa39e0baec501` | APACHE+MIT | tools | none |
| `wasm-bindgen-macro` | 0.2.130 | `6e931a02a39abdbf66966fc35902b5ed58344750a70885bed4ebb3d8eaf28ed9` | APACHE+MIT | std+tools | none |
| `wasm-bindgen-macro-support` | 0.2.130 | `2ca4b54280e455bd831e33a6b8e734baf432fe63fbc35c42ac14ce67a043a53a` | APACHE+MIT | std+tools | none |
| `wasm-bindgen-shared` | 0.2.130 | `3b1f9c3798725016c6ee5f2f57869ec0831e8bbc0ab0310a86e787e97f41389e` | APACHE+MIT | std+tools | none |
| `web-sys` | 0.3.107 | `d7d179596ff5ec0f6de4db64d54011bde6289cc49603d3a6e4ce3f329207ab88` | APACHE+MIT | tools | none |
| `web-time` | 1.1.0 | `5a6580f308b1fad9207618087a65c04e7a10bc77e02c8e84e9b00dd4b12fa0bb` | APACHE+MIT | std+tools | none |
| `weezl` | 0.1.12 | `a28ac98ddc8b9274cb41bb4d9d4d5c425b6020c50c46f25559911905610b4a88` | APACHE+MIT | std | none |
| `wgpu` | 24.0.5 | `6b0b3436f0729f6cdf2e6e9201f3d39dc95813fad61d826c1ed07918b4539353` | APACHE+MIT | tools | none |
| `wgpu-core` | 24.0.5 | `7f0aa306497a238d169b9dc70659105b4a096859a34894544ca81719242e1499` | APACHE+MIT | tools | none |
| `wgpu-hal` | 24.0.4 | `f112f464674ca69f3533248508ee30cb84c67cf06c25ff6800685f5e0294e259` | APACHE+MIT | tools | none |
| `wgpu-types` | 24.0.0 | `50ac044c0e76c03a0378e7786ac505d010a873665e2d51383dcff8dd227dc69c` | APACHE+MIT | tools | none |
| `winapi` | 0.3.9 | `5c839a674fcd7a98952e593242ea400abe93992746761e38641405d28b00f419` | APACHE+MIT | xtask | none |
| `winapi-i686-pc-windows-gnu` | 0.4.0 | `ac3b87c63620426dd9b991e5ce0329eff545bccbbb34f3be09ff6fb6ab51b7b6` | none | xtask | none |
| `winapi-x86_64-pc-windows-gnu` | 0.4.0 | `712e227841d057c1ee1cd2fb22fa7e5a5461ae8e48fa2ca79ec42cfc1931183f` | none | xtask | none |
| `windows` | 0.58.0 | `dd04d41d93c4992d421894c18c8b43496aa748dd4c081bac0dc93eb0489272b6` | APACHE+MIT | tools | none |
| `windows-core` | 0.58.0 | `6ba6d44ec8c2591c134257ce647b7ea6b20335bf6379a27dac5f1641fcf59f99` | APACHE+MIT | tools | none |
| `windows-implement` | 0.58.0 | `2bbd5b46c938e506ecbce286b6628a02171d56153ba733b6c741fc627ec9579b` | APACHE+MIT | tools | none |
| `windows-interface` | 0.58.0 | `053c4c462dc91d3b1504c6fe5a726dd15e216ba718e84a0e46a88fbe5ded3515` | APACHE+MIT | tools | none |
| `windows-link` | 0.1.3 | `5e6ad25900d524eaabdbbb96d20b4311e1e7ae1699af4fb28c17ae66c80d798a` | APACHE+MIT | kernel | none |
| `windows-link` | 0.101.0 | `f4e57b2aae53a240c62b65069a63eaf8d5fa747f5d0d8e670c5210a98847bce4` | APACHE+MIT | tools | none |
| `windows-link` | 0.2.1 | `f0805222e57f7521d6a62e36fa9163bc891acd422f971defe97d64e70d0a4fe5` | APACHE+MIT | std+tools | none |
| `windows-result` | 0.2.0 | `1d1043d8214f791817bab27572aaa8af63732e11bf84aa21a45a78d6c317ae0e` | APACHE+MIT | tools | none |
| `windows-strings` | 0.1.0 | `4cd9b125c486025df0eabcb585e62173c6c9eddcec5d117d3b6e8c30e2ee4d10` | APACHE+MIT | tools | none |
| `windows-sys` | 0.101.0 | `eed2df9f5f458664c87437f6758f0d93085b06433bf66b2b84c23c19f3d2012c` | APACHE+MIT | tools | none |
| `windows-sys` | 0.45.0 | `75283be5efb2831d37ea142365f009c02ec203cd29a3ebecbc093d52315b66d0` | APACHE+MIT | tools | none |
| `windows-sys` | 0.52.0 | `282be5f36a8ce781fad8c8ae18fa3f9beff57ec1b52cb3de0789201425d9a33d` | APACHE+MIT | std+tools | none |
| `windows-sys` | 0.59.0 | `1e38bc4d79ed67fd075bcc251a1c39b32a1776bbe92e5bef1f0bf1f8c531853b` | APACHE+MIT | tools | none |
| `windows-sys` | 0.60.2 | `f2f500e4d28234f72040990ec9d39e3a6b950f9f22d3dba18416c35882612bcb` | APACHE+MIT | kernel | none |
| `windows-sys` | 0.61.2 | `ae137229bcbd6cdf0f7b80a31df61766145077ddf49416a728b02cb3921ff3fc` | APACHE+MIT | std+tools | none |
| `windows-targets` | 0.42.2 | `8e5180c00cd44c9b1c88adb3693291f1cd93605ded80c250a75d472756b4d071` | APACHE+MIT | tools | none |
| `windows-targets` | 0.52.6 | `9b724f72796e036ab90c1021d4780d4d3d648aca59e491e6b98e725b84e99973` | APACHE+MIT | std+tools | none |
| `windows-targets` | 0.53.3 | `d5fe6031c4041849d7c496a8ded650796e7b6ecc19df1a431c1a363342e5dc91` | APACHE+MIT | kernel | none |
| `windows_aarch64_gnullvm` | 0.42.2 | `597a5118570b68bc08d8d59125332c54f1ba9d9adeedeef5b99b02ba2b0698f8` | APACHE+MIT | tools | none |
| `windows_aarch64_gnullvm` | 0.52.6 | `32a4622180e7a0ec044bb555404c800bc9fd9ec262ec147edd5989ccd0c02cd3` | APACHE+MIT | std+tools | none |
| `windows_aarch64_gnullvm` | 0.53.0 | `86b8d5f90ddd19cb4a147a5fa63ca848db3df085e25fee3cc10b39b6eebae764` | APACHE+MIT | kernel | none |
| `windows_aarch64_msvc` | 0.42.2 | `e08e8864a60f06ef0d0ff4ba04124db8b0fb3be5776a5cd47641e942e58c4d43` | APACHE+MIT | tools | none |
| `windows_aarch64_msvc` | 0.52.6 | `09ec2a7bb152e2252b53fa7803150007879548bc709c039df7627cabbd05d469` | APACHE+MIT | std+tools | none |
| `windows_aarch64_msvc` | 0.53.0 | `c7651a1f62a11b8cbd5e0d42526e55f2c99886c77e007179efff86c2b137e66c` | APACHE+MIT | kernel | none |
| `windows_i686_gnu` | 0.42.2 | `c61d927d8da41da96a81f029489353e68739737d3beca43145c8afec9a31a84f` | APACHE+MIT | tools | none |
| `windows_i686_gnu` | 0.52.6 | `8e9b5ad5ab802e97eb8e295ac6720e509ee4c243f69d781394014ebfe8bbfa0b` | APACHE+MIT | std+tools | none |
| `windows_i686_gnu` | 0.53.0 | `c1dc67659d35f387f5f6c479dc4e28f1d4bb90ddd1a5d3da2e5d97b42d6272c3` | APACHE+MIT | kernel | none |
| `windows_i686_gnullvm` | 0.52.6 | `0eee52d38c090b3caa76c563b86c3a4bd71ef1a819287c19d586d7334ae8ed66` | APACHE+MIT | std+tools | none |
| `windows_i686_gnullvm` | 0.53.0 | `9ce6ccbdedbf6d6354471319e781c0dfef054c81fbc7cf83f338a4296c0cae11` | APACHE+MIT | kernel | none |
| `windows_i686_msvc` | 0.42.2 | `44d840b6ec649f480a41c8d80f9c65108b92d89345dd94027bfe06ac444d1060` | APACHE+MIT | tools | none |
| `windows_i686_msvc` | 0.52.6 | `240948bc05c5e7c6dabba28bf89d89ffce3e303022809e73deaefe4f6ec56c66` | APACHE+MIT | std+tools | none |
| `windows_i686_msvc` | 0.53.0 | `581fee95406bb13382d2f65cd4a908ca7b1e4c2f1917f143ba16efe98a589b5d` | APACHE+MIT | kernel | none |
| `windows_x86_64_gnu` | 0.42.2 | `8de912b8b8feb55c064867cf047dda097f92d51efad5b491dfb98f6bbb70cb36` | APACHE+MIT | tools | none |
| `windows_x86_64_gnu` | 0.52.6 | `147a5c80aabfbf0c7d901cb5895d1de30ef2907eb21fbbab29ca94c5b08b1a78` | APACHE+MIT | std+tools | none |
| `windows_x86_64_gnu` | 0.53.0 | `2e55b5ac9ea33f2fc1716d1742db15574fd6fc8dadc51caab1c16a3d3b4190ba` | APACHE+MIT | kernel | none |
| `windows_x86_64_gnullvm` | 0.42.2 | `26d41b46a36d453748aedef1486d5c7a85db22e56aff34643984ea85514e94a3` | APACHE+MIT | tools | none |
| `windows_x86_64_gnullvm` | 0.52.6 | `24d5b23dc417412679681396f2b49f3de8c1473deb516bd34410872eff51ed0d` | APACHE+MIT | std+tools | none |
| `windows_x86_64_gnullvm` | 0.53.0 | `0a6e035dd0599267ce1ee132e51c27dd29437f63325753051e71dd9e42406c57` | APACHE+MIT | kernel | none |
| `windows_x86_64_msvc` | 0.42.2 | `9aec5da331524158c6d1a4ac0ab1541149c0b9505fde06423b02f5ef0106b9f0` | APACHE+MIT | tools | none |
| `windows_x86_64_msvc` | 0.52.6 | `589f6da84c646204747d1270a2a5661ea66ed1cced2631d546fdfb155959f9ec` | APACHE+MIT | std+tools | none |
| `windows_x86_64_msvc` | 0.53.0 | `271414315aff87387382ec3d271b52d7ae78726f5d44ac98b4f4030c91880486` | APACHE+MIT | kernel | none |
| `wnaf` | 0.14.1 | `795ca18b3fdb5e62bf982199278341ddcf7ebf7d32e25e212ad05d496e95f6fa` | APACHE+MIT | std | none |
| `x11rb` | 0.13.2 | `9993aa5be5a26815fe2c3eacfc1fde061fc1a1f094bf1ad2a18bf9c495dd7414` | APACHE+MIT | tools | none |
| `x11rb-protocol` | 0.13.2 | `ea6fc2961e4ef194dcbfe56bb845534d0dc8098940c7e5c012a258bfec6701bd` | APACHE+MIT | tools | none |
| `zeroize` | 1.9.2 | `85ccff8a4805aba1eaa4cd4afcd49f7557dd2cf5fd79ffc37f8959466effc5aa` | APACHE+MIT | kernel+std+tools | none |
| `zeroize_derive` | 1.5.0 | `3c50655cbb0fe3fc43170059e702f1ce5e19b84cec58dc87b037a09935c2f328` | APACHE+MIT | kernel+std+tools | none |

### Other permissive components

Every remaining crate elects a permissive licence.  The **Licence expression** column is the packaged SPDX expression; **Elected** is what r9 relies on.  No expression below elects a copyleft or MPL-2.0 licence.

| Crate | Version | Licence expression | Elected | Checksum | Licence files | Scope | NOTICE |
|---|---|---|---|---|---|---|---|
| `adler2` | 2.0.1 | `0BSD OR MIT OR Apache-2.0` | `MIT` | `320119579fcad9c21884f5c4861d16174d0e06250625266f50fe6898340abefa` | 0BSD+APACHE+MIT | kernel+std+tools | none |
| `aho-corasick` | 1.1.5 | `Unlicense OR MIT` | `MIT` | `c982642fa9e8606056828ee9a8505737230110bb1099153c79efe865c59d12ba` | MIT | std | none |
| `android-properties` | 0.2.2 | `MIT` | `MIT` | `fc7eb209b1518d6bb87b283c20095f5228ecda460da70b44f0802523dea6da04` | MIT | tools | none |
| `atty` | 0.2.14 | `MIT` | `MIT` | `d9b39be18770d11421cdb1b9947a45dd3f37e93092cbf377614828a319d5fee8` | MIT | xtask | none |
| `bitstruct` | 0.1.1 | `MIT` | `MIT` | `a1b10c3912af09af44ea1dafe307edb5ed374b2a32658eb610e372270c9017b4` | none | kernel | none |
| `bitstruct_derive` | 0.1.0 | `MIT` | `MIT` | `35fd19022c2b750d14eb9724c204d08ab7544570105b3b466d8a9f2f3feded27` | none | kernel | none |
| `blake3` | 1.8.7 | `CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception` | `Apache-2.0` | `6d9e454fc11f76977dc803893aff6304ed33d6a26efae8696573bea74baa27ae` | APACHE+CC0 | kernel+std+tools | none |
| `blake3` | 1.8.9 | `CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception` | `Apache-2.0` | `68fe79e887dd9b3d00ffb29973ff39df3d99b81e6fefbde49636989bd56264d6` | APACHE+CC0 | std | none |
| `block` | 0.1.6 | `MIT` | `MIT` | `0d8c1fef690941d3e7788d328517591fecc684c084084702d6ff1641e993699a` | none | tools | none |
| `block2` | 0.5.1 | `MIT` | `MIT` | `2c132eebf10f5cad5289222520a4a058514204aed6d791f1cf4fe8088b82d15f` | none | tools | none |
| `bytemuck` | 1.25.2 | `Zlib OR Apache-2.0 OR MIT` | `MIT` | `95832e849adfb21180ccb6826a99da14e5d266ae5c2e668e1602cf234f153797` | APACHE+MIT+ZLIB | std+tools | none |
| `bytemuck_derive` | 1.12.1 | `Zlib OR Apache-2.0 OR MIT` | `MIT` | `6a1f896587b6f2c069c73d2f0913e2d590c3990285cd2f0b6aa02b786b4c679c` | APACHE+MIT+ZLIB | tools | none |
| `byteorder` | 1.5.0 | `Unlicense OR MIT` | `MIT` | `1fd0f2584146f6f2ef48085050886acf353beff7305ebd1ae69500e27c67f64b` | MIT | kernel | none |
| `byteorder` | 1.5.1 | `Unlicense OR MIT` | `MIT` | `34fb07aac3b9f547c7af8dc897dfe73c10847b6c71130c364bdd7891d979c816` | MIT | std+tools | none |
| `byteorder-lite` | 0.1.0 | `Unlicense OR MIT` | `MIT` | `8f1fe948ff07f4bd06c30984e69f5b4899c516a3ef74f34df92a2df2ab535495` | MIT | std | none |
| `bytes` | 1.12.2 | `MIT` | `MIT` | `776dfebd015e2d8732c684a2c71003674ccb49457b539b9e82151ba38e96dd7c` | MIT | tools | none |
| `calloop` | 0.13.0 | `MIT` | `MIT` | `b99da2f8558ca23c71f4fd15dc57c906239752dd27ff3c00a1d56b685b7cbfec` | MIT | tools | none |
| `calloop-wayland-source` | 0.3.0 | `MIT` | `MIT` | `95a66a987056935f7efce4ab5668920b5d0dac4a7c99991a67395f13702ddd20` | MIT | tools | none |
| `cfb` | 0.17.0 | `MIT` | `MIT` | `e248fafff4fe4ec504973c4f6789f29f1b5d5131f2999949abba8e661275d197` | MIT | std | none |
| `cfg_aliases` | 0.2.2 | `MIT` | `MIT` | `f079e83a288787bcd14a6aea84cee5c87a67c5a3e660c30f557a3d24761b3527` | MIT | tools | NOTICES.md |
| `color_quant` | 1.1.0 | `MIT` | `MIT` | `3d7b894f5411737b7867f4827955924d7c254fc9f4d91a6aad6b097804b1018b` | MIT | std | none |
| `combine` | 4.6.10 | `MIT` | `MIT` | `4975c25ba6a0c525b83d1595ce81a38c8fdfe494c9d54a16d4b5509c57f8dc22` | MIT | tools | none |
| `constant_time_eq` | 0.4.2 | `CC0-1.0 OR MIT-0 OR Apache-2.0` | `Apache-2.0` | `3d52eff69cd5e647efe296129160853a42795992097e8af39800e1060caeea9b` | APACHE+CC0+MIT | kernel+std+tools | none |
| `constant_time_eq` | 0.6.2 | `CC0-1.0 OR MIT-0 OR Apache-2.0` | `Apache-2.0` | `144e7f1de087984240b7816d47f698b414979faa6f40839c5b86d6bd47db57b7` | APACHE+CC0+MIT | std | none |
| `core_maths` | 0.1.1 | `MIT` | `MIT` | `77745e017f5edba1a9c1d854f6f3a52dac8a12dd5af5d2f54aecf61e43d80d30` | MIT | std | none |
| `cursor-icon` | 1.2.0 | `MIT OR Apache-2.0 OR Zlib` | `MIT` | `f27ae1dd37df86211c42e150270f82743308803d90a6f6e6651cd730d5e1732f` | APACHE+MIT+ZLIB | tools | none |
| `curve25519-dalek` | 4.1.2 | `BSD-3-Clause` | `BSD-3-Clause` | `0a677b8922c94e01bdbb12126b0bc852f00447528dee1782229af9c720c3f348` | BSD | kernel+std+tools | none |
| `curve25519-dalek` | 5.1.0 | `BSD-3-Clause` | `BSD-3-Clause` | `94c1aa5a9b7626ed65ac0cf5ea9d4f1547af89017fbac20bd4de40022fff516f` | BSD | std | none |
| `dispatch` | 0.2.0 | `MIT` | `MIT` | `bd0c93bb4b0c6d9b77f4435b0ae98c24d17f1c45b2ff844c6151a07256ca923b` | none | tools | none |
| `dlib` | 0.5.3 | `MIT` | `MIT` | `ab8ecd87370524b461f8557c119c405552c396ed91fc0a8eec68679eab26f94a` | MIT | tools | none |
| `dpi` | 0.1.2 | `Apache-2.0 AND MIT` | `Apache-2.0 + MIT` | `d8b14ccef22fc6f5a8f4d7d768562a182c04ce9a3b3157b91390b52ddfdf1a76` | APACHE+MIT | tools | none |
| `ed25519-dalek` | 2.1.1 | `BSD-3-Clause` | `BSD-3-Clause` | `4a3daa8e81a3963a60642bcc1f90a670680bd4a77535faa384e9d1c79d620871` | BSD | kernel+std+tools | none |
| `ed25519-dalek` | 3.0.0 | `BSD-3-Clause` | `BSD-3-Clause` | `6ebaa1a2bf1290ab3bfe5a7b771d050ebffab2711c19a81691c683a5144a25de` | BSD | std | none |
| `encoding_rs` | 0.8.44 | `(Apache-2.0 OR MIT) AND BSD-3-Clause` | `BSD-3-Clause + MIT` | `89253175e704ab869b04f9db224d38630e0211a53841a79181deae0889e169f5` | APACHE+MIT+BSD | std | none |
| `fatfs` | 0.3.6 | `MIT` | `MIT` | `05669f8e7e2d7badc545c513710f0eba09c2fbef683eb859fd79c46c355048e0` | MIT | std | none |
| `fiat-crypto` | 0.2.9 | `MIT OR Apache-2.0 OR BSD-1-Clause` | `MIT` | `28dea519a9695b9977216879a3ebfddf92f1c08c05d984f8996aecd6ecdc811d` | APACHE+BSD+MIT | kernel+std+tools | none |
| `fiat-crypto` | 0.3.0 | `MIT OR Apache-2.0 OR BSD-1-Clause` | `MIT` | `64cd1e32ddd350061ae6edb1b082d7c54915b5c672c389143b9a63403a109f24` | APACHE+BSD+MIT | std | none |
| `foldhash` | 0.1.5 | `Zlib` | `Zlib` | `d9c4f5dac5e15c24eb999c26181a6ca40b39fe946cbe4c263c7209467bc83af2` | ZLIB | std+tools | none |
| `fontdue` | 0.9.5 | `MIT OR Apache-2.0 OR Zlib` | `MIT` | `e796cb6894e6418daacea84b28dd4f98d3b32c74d5bb452ba1ecfbf5ad8e84ca` | APACHE+MIT+ZLIB | std | none |
| `generic-array` | 0.14.7 | `MIT` | `MIT` | `85649ca51fd72272d7821adaf274ad91c288277713d9c18820d8499a7ff69e9a` | MIT | kernel+std+tools | none |
| `glow` | 0.16.0 | `MIT OR Apache-2.0 OR Zlib` | `MIT` | `c5e5ea60d70410161c8bf5da3fdfeaa1c72ed2c15f8bbb9d19fe3a4fad085f08` | APACHE+MIT+ZLIB | tools | none |
| `hexf-parse` | 0.2.1 | `CC0-1.0` | `CC0-1.0` | `dfa686283ad6dd069f105e5ab091b04c62850d3e4cf5d67debad1933f55023df` | none | tools | none |
| `html5gum` | 0.9.2 | `MIT` | `MIT` | `2ab2ccf7fd3df0a813616f38ff8f557cdae34f06664ceb81a67241cc54bc2626` | MIT | std | none |
| `libbz2-rs-sys` | 0.2.7 | `bzip2-1.0.6` | `bzip2-1.0.6` | `a5314d1d545fce0307c770d791adf20d997e0b63b64e1ffeed8a920e290eabe4` | BSD+BZIP2 | std | none |
| `libloading` | 0.8.9 | `ISC` | `ISC` | `d7c4b02199fee7c5d21a5ae7d8cfa79a6ef5bb2fc834d6e9058e89c825efdc55` | ISC+0BSD | tools | none |
| `libm` | 0.2.16 | `MIT` | `MIT` | `b6d2cec3eae94f9f509c767b45932f1ada8350c4bdb85af2fcab4a3c14807981` | APACHE+MIT | std | none |
| `libredox` | 0.1.25 | `MIT` | `MIT` | `61ff90caf6077a803a240f62fdbe88645a890bbca49ef8174c3cb0404362171d` | MIT | tools | none |
| `linux-raw-sys` | 0.12.1 | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | `MIT` | `32a66949e030da00e8c7d4434b251670a91556f4144941d37452769c25d58a53` | APACHE+MIT | std+tools | none |
| `linux-raw-sys` | 0.4.15 | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | `MIT` | `d26c52dbd32dccf2d10cac7725f8eae5296885fb5703b261f7d0a0739ec807ab` | APACHE+MIT | tools | none |
| `lru` | 0.12.5 | `MIT` | `MIT` | `234cf4f4a04dc1f57e24b96cc0cd600cf2af460d4161ac5ecdd0af8e1f3b2a38` | MIT | std+tools | none |
| `malloc_buf` | 0.0.6 | `MIT` | `MIT` | `62bb907fe88d54d8d9ce32a3cceab4218ed2f6b7d35617cafe9adf84e43919cb` | none | tools | none |
| `managed` | 0.8.0 | `0BSD` | `0BSD` | `0ca88d725a0a943b096803bd34e73a4437208b6077654cc4ecb2947a5f91618d` | 0BSD | kernel+std+tools | none |
| `memchr` | 2.8.4 | `Unlicense OR MIT` | `MIT` | `4566d79b1fa17cb1520b5ec00f8d8865b2121b8e2e27a6ebbac504f45d86eb36` | MIT | std+tools | none |
| `memoffset` | 0.9.1 | `MIT` | `MIT` | `488016bfae457b036d996092f6cb448677611ce4449e970ceaf42695203f218a` | MIT | kernel+std+tools | none |
| `miniz_oxide` | 0.8.9 | `MIT OR Zlib OR Apache-2.0` | `MIT` | `1fa76a2c86f704bdb222d66965fb3d63269ce38518b83cb0575fca855ebb6316` | MIT+APACHE+ZLIB | std | none |
| `miniz_oxide` | 0.9.1 | `MIT OR Zlib OR Apache-2.0` | `MIT` | `b63fbc4a50860e98e7b2aa7804ded1db5cbc3aff9193adaff57a6931bf7c4b4c` | MIT+APACHE+ZLIB | kernel+std+tools | none |
| `moxcms` | 0.8.2 | `BSD-3-Clause OR Apache-2.0` | `Apache-2.0` | `c43bc72de2af4ccf9054523f29f90a5d5358c7fa55b10cbed92de2208ba71191` | APACHE+BSD | std | none |
| `num_enum` | 0.7.4 | `BSD-3-Clause OR MIT OR Apache-2.0` | `MIT` | `a973b4e44ce6cad84ce69d797acf9a044532e4184c4f267913d1b546a0727b7a` | APACHE+BSD+MIT | kernel | none |
| `num_enum` | 0.7.6 | `BSD-3-Clause OR MIT OR Apache-2.0` | `MIT` | `5d0bca838442ec211fa11de3a8b0e0e8f3a4522575b5c4c06ed722e005036f26` | APACHE+BSD+MIT | tools | none |
| `num_enum_derive` | 0.7.4 | `BSD-3-Clause OR MIT OR Apache-2.0` | `MIT` | `77e878c846a8abae00dd069496dbe8751b16ac1c3d6bd2a7283a938e8228f90d` | APACHE+BSD+MIT | kernel | none |
| `num_enum_derive` | 0.7.6 | `BSD-3-Clause OR MIT OR Apache-2.0` | `MIT` | `680998035259dcfcafe653688bf2aa6d3e2dc05e98be6ab46afb089dc84f1df8` | APACHE+BSD+MIT | tools | none |
| `objc` | 0.2.7 | `MIT` | `MIT` | `915b1b472bc21c53464d6c8461c9d3af805ba1ef837e1cac254428f4a77177b1` | MIT | tools | none |
| `objc-sys` | 0.3.5 | `MIT` | `MIT` | `cdb91bdd390c7ce1a8607f35f3ca7151b65afc0ff5ff3b34fa350f7d7c7e4310` | none | tools | none |
| `objc2` | 0.5.3 | `MIT` | `MIT` | `19d5490aaf8f1d7cf7688dfa9b0ce07900e168852c45cd2c03f534dfd27cfd0b` | none | tools | none |
| `objc2-app-kit` | 0.2.2 | `MIT` | `MIT` | `e4e89ad9e3d7d297152b17d39ed92cd50ca8063a89a9fa569046d41568891eff` | none | tools | none |
| `objc2-cloud-kit` | 0.2.2 | `MIT` | `MIT` | `74dd3b56391c7a0596a295029734d3c1c5e7e510a4cb30245f8221ccea96b009` | none | tools | none |
| `objc2-contacts` | 0.2.2 | `MIT` | `MIT` | `a5ff520e9c33812fd374d8deecef01d4a840e7b41862d849513de77e44aa4889` | none | tools | none |
| `objc2-core-data` | 0.2.2 | `MIT` | `MIT` | `617fbf49e071c178c0b24c080767db52958f716d9eabdf0890523aeae54773ef` | none | tools | none |
| `objc2-core-image` | 0.2.2 | `MIT` | `MIT` | `55260963a527c99f1819c4f8e3b47fe04f9650694ef348ffd2227e8196d34c80` | none | tools | none |
| `objc2-core-location` | 0.2.2 | `MIT` | `MIT` | `000cfee34e683244f284252ee206a27953279d370e309649dc3ee317b37e5781` | none | tools | none |
| `objc2-encode` | 4.1.0 | `MIT` | `MIT` | `ef25abbcd74fb2609453eb695bd2f860d389e457f67dc17cafc8b8cbc89d0c33` | none | tools | none |
| `objc2-foundation` | 0.2.2 | `MIT` | `MIT` | `0ee638a5da3799329310ad4cfa62fbf045d5f56e3ef5ba4149e7452dcf89d5a8` | none | tools | none |
| `objc2-link-presentation` | 0.2.2 | `MIT` | `MIT` | `a1a1ae721c5e35be65f01a03b6d2ac13a54cb4fa70d8a5da293d7b0020261398` | none | tools | none |
| `objc2-metal` | 0.2.2 | `MIT` | `MIT` | `dd0cba1276f6023976a406a14ffa85e1fdd19df6b0f737b063b95f6c8c7aadd6` | none | tools | none |
| `objc2-quartz-core` | 0.2.2 | `MIT` | `MIT` | `e42bee7bff906b14b167da2bac5efe6b6a07e6f7c0a21a7308d40c960242dc7a` | none | tools | none |
| `objc2-symbols` | 0.2.2 | `MIT` | `MIT` | `0a684efe3dec1b305badae1a28f6555f6ddd3bb2c2267896782858d5a78404dc` | none | tools | none |
| `objc2-ui-kit` | 0.2.2 | `MIT` | `MIT` | `b8bb46798b20cd6b91cbd113524c490f1686f4c4e8f49502431415f3512e2b6f` | none | tools | none |
| `objc2-uniform-type-identifiers` | 0.2.2 | `MIT` | `MIT` | `44fa5f9748dbfe1ca6c0b79ad20725a11eca7c2218bceb4b005cb1be26273bfe` | none | tools | none |
| `objc2-user-notifications` | 0.2.2 | `MIT` | `MIT` | `76cfcbf642358e8689af64cee815d139339f3ed8ad05103ed5eaf73db8d84cb3` | none | tools | none |
| `orbclient` | 0.3.55 | `MIT` | `MIT` | `5df339f526ea9a60e371768d50efc2f2508c7203290731565d1f7a6f71d21747` | MIT | tools | none |
| `ordered-float` | 4.6.0 | `MIT` | `MIT` | `7bb71e1b3fa6ca1c61f383464aaf2bb0e2f8e772a1f01d486832464de363b951` | MIT | tools | none |
| `pxfm` | 0.2.1 | `BSD-3-Clause OR Apache-2.0` | `Apache-2.0` | `5688da11ccf90d77535f99e6ea6db13c1c8930cfd0f48a28e00127750724006d` | APACHE+BSD | std | none |
| `pxfm` | 0.2.2 | `BSD-3-Clause OR Apache-2.0` | `Apache-2.0` | `9d5207175643fe365c695fd1305b42d6092df342c55a9e9468fed7f65b6ad54f` | APACHE+BSD | std | none |
| `quick-xml` | 0.41.0 | `MIT` | `MIT` | `e660451e55124f798a69a5af3f49ccfbefbd41910eefd25caf2393e1f3473ec1` | MIT | tools | none |
| `r-efi` | 5.3.0 | `MIT OR Apache-2.0 OR LGPL-2.1-or-later` | `MIT` | `69cdb34c158ceb288df11e18b4bd39de994f6657d83847bdffdbd7f346754b0f` | none | tools | none |
| `r-efi` | 7.2.0 | `MIT OR Apache-2.0 OR LGPL-2.1-or-later` | `MIT` | `985ede7b27e96936c369ba18787c9178af0ef38d130792fc88e936242a7071c4` | none | tools | none |
| `raw-cpuid` | 10.7.0 | `MIT` | `MIT` | `6c297679cb867470fa8c9f67dbba74a78d78e3e98d7cf2b08d6d71540f797332` | MIT | kernel | none |
| `raw-window-handle` | 0.6.2 | `MIT OR Apache-2.0 OR Zlib` | `MIT` | `20675572f6f24e9e76ef639bc5552774ed45f1c30e2951e1e99c59888861c539` | APACHE+MIT+ZLIB | tools | none |
| `redox_syscall` | 0.4.1 | `MIT` | `MIT` | `4722d768eff46b75989dd134e5c353f0d6296e5aaa3132e776cbdb56be7731aa` | MIT | tools | none |
| `redox_syscall` | 0.5.18 | `MIT` | `MIT` | `ed2bf2547551a7053d6fdfafda3f938979645c44812fbfcda098faae3f1a362d` | MIT | tools | none |
| `redox_syscall` | 0.9.5 | `MIT` | `MIT` | `580c875845b41ecb1564ad1ae4703044cef774145e3d7a94dc2b3fa7c97868fd` | MIT | tools | none |
| `ring` | 0.17.14 | `Apache-2.0 AND ISC` | `Apache-2.0 + ISC` | `a4689e6c2294d81e88dc6261c768b63bc4fcdb852be6d1352498b114f61383b7` | APACHE+BSD+0BSD+MIT | std | none |
| `rnix` | 0.11.0 | `MIT` | `MIT` | `bb35cedbeb70e0ccabef2a31bcff0aebd114f19566086300b8f42c725fc2cb5f` | MIT | kernel+std+tools | none |
| `rustix` | 0.38.44 | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | `MIT` | `fdb5bc1ae2baa591800df16c9ca78619bf65c0488b41b96ccec5d11220d8c154` | APACHE+MIT | tools | none |
| `rustix` | 1.1.6 | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | `MIT` | `e5e76742e5294153d4dde1207dbec5bdd81eef6fabdc0d2118babadabfd858aa` | APACHE+MIT | std+tools | none |
| `rustls` | 0.23.46 | `Apache-2.0 OR ISC OR MIT` | `MIT` | `48e13bd8c0e9365c43cfa5c9e8f9ad49d3c8444926c9aac819e0e4dc503c8fdf` | APACHE+ISC+MIT | std | none |
| `rustls-pemfile` | 2.2.0 | `Apache-2.0 OR ISC OR MIT` | `MIT` | `dce314e5fee3f39953d46bb63bb8a46d40c2f8fb7cc5a3b6cab2bde9721d6e50` | APACHE+ISC+MIT | std | none |
| `rustls-webpki` | 0.103.17 | `ISC` | `ISC` | `e3a0760a887c14823fca5a1c970b01d47c328c696c0c64829d1df50e8f853fd5` | none | std | none |
| `same-file` | 1.0.6 | `Unlicense/MIT` | `MIT` | `93fc1dc3aaa9bfed95e02e6eadabb4baf7e3078b0bd1b4d7b6b0b68378900502` | MIT | tools | none |
| `sbi-rt` | 0.0.3 | `MulanPSL-2.0 OR MIT` | `MIT` | `7fbaa69be1eedc61c426e6d489b2260482e928b465360576900d52d496a58bd0` | MIT | kernel | none |
| `sbi-spec` | 0.0.7 | `MulanPSL-2.0 OR MIT` | `MIT` | `e6e36312fb5ddc10d08ecdc65187402baba4ac34585cb9d1b78522ae2358d890` | MIT | kernel | none |
| `simd-adler32` | 0.3.10 | `MIT` | `MIT` | `3a219298ac11a56ea9a6d2120044824d6f01aeb034955e7af7bc16858527deea` | MIT | std | none |
| `simple-dns` | 0.13.1 | `MIT` | `MIT` | `8aea2b78df6bbe38fb98d2c8140ada65fb63a314246a0c38626140dd21c69ff7` | MIT | std | none |
| `slab` | 0.4.12 | `MIT` | `MIT` | `0c790de23124f9ab44544d7ac05d60440adc586479ce501c1d6d7da3cd8c9cf5` | MIT | std+tools | none |
| `slotmap` | 1.1.1 | `Zlib` | `Zlib` | `bdd58c3c93c3d278ca835519292445cb4b0d4dc59ccfdf7ceadaab3f8aeb4038` | ZLIB | tools | none |
| `smithay-client-toolkit` | 0.19.2 | `MIT` | `MIT` | `3457dea1f0eb631b4034d61d4d8c32074caa6cd1ab2d59f2327bd8461e2c0016` | MIT | tools | none |
| `smoltcp` | 0.14.0 | `0BSD` | `0BSD` | `b6f8b28ad56c6e35524a37dd492af5d1a47e31e1a4d175cd12f89c075f01980f` | 0BSD | kernel+std+tools | none |
| `strsim` | 0.10.0 | `MIT` | `MIT` | `73473c0e59e6d5812c5dfe2a064a6444949f089e20eec9a2e5506596494e4623` | MIT | xtask | none |
| `strsim` | 0.11.1 | `MIT` | `MIT` | `7da8b5736845d9f2fcb837ea5d9e2628564b3b043a70948a3f0b778838c5fb4f` | MIT | kernel | none |
| `strum` | 0.26.3 | `MIT` | `MIT` | `8fec0f0aef304996cf250b31b5a10dee7980c85da9d759361292b8bca5a18f06` | MIT | tools | none |
| `strum_macros` | 0.26.4 | `MIT` | `MIT` | `4c6bee85a5a24955dc440386795aa378cd9cf82acd5f764469152d2270e581be` | MIT | tools | none |
| `subtle` | 2.6.1 | `BSD-3-Clause` | `BSD-3-Clause` | `13c2bddecc57b384dee18652358fb23172facb8a2c51ccc10d74c157bdea3292` | BSD | kernel+std+tools | none |
| `target-lexicon` | 0.13.3 | `Apache-2.0 WITH LLVM-exception` | `Apache-2.0 WITH LLVM-exception` | `df7f62577c25e07834649fc3b39fafdc597c0a3527dc1c60129201ccfcbaa50c` | APACHE | kernel | none |
| `termcolor` | 1.1.3 | `Unlicense OR MIT` | `MIT` | `bab24d30b911b2376f3a13cc2cd443142f0c81dda04c118693e35b3835757755` | MIT | xtask | none |
| `termcolor` | 1.4.1 | `Unlicense OR MIT` | `MIT` | `06794f8f6c5c898b3275aebefa6b8a1cb24cd2c6c79397ab15774837a0bc5755` | MIT | tools | none |
| `textwrap` | 0.15.0 | `MIT` | `MIT` | `b1141d4d61095b28419e22cb0bbf02755f5e54e0526f97f1e3d1d160e60885fb` | MIT | xtask | none |
| `tokio` | 1.54.2 | `MIT` | `MIT` | `f7702d3d4e86c25d85d951165f46c3ca888d603a63ed730268bec62f60d67312` | MIT | tools | none |
| `tracing` | 0.1.44 | `MIT` | `MIT` | `63e71662fa4b2a2c3a26f570f037eb95bb1f85397f3cd8076caed2f026a6d100` | MIT | tools | none |
| `tracing-core` | 0.1.37 | `MIT` | `MIT` | `35ce68ad442924d0ecb5b35745e9f6c4acff2825ebb76cfccafacef9eed5315f` | MIT | tools | none |
| `unicode-ident` | 1.0.19 | `(MIT OR Apache-2.0) AND Unicode-3.0` | `MIT + Unicode-3.0` | `f63a545481291138910575129486daeaf8ac54aee4387fe7906919f7830c7d9d` | APACHE+MIT+UNICODE | kernel | none |
| `unicode-ident` | 1.0.27 | `(MIT OR Apache-2.0) AND Unicode-3.0` | `MIT + Unicode-3.0` | `a2c754d6c33795a1c324727428e5a7dedb5b06195f9890bdbcba760d3e246563` | APACHE+MIT+UNICODE | std+tools | none |
| `untrusted` | 0.9.0 | `ISC` | `ISC` | `8ecb6da28b8a351d773b68d5825ac39017e680750f980f3a1a85cd8dd28a47c1` | none | std | none |
| `walkdir` | 2.5.1 | `Unlicense/MIT` | `MIT` | `b42e295b7452c4604982280d8586001fcad9b8b201cac67bca9771e7a7475403` | MIT | tools | none |
| `wasi` | 0.11.1+wasi-snapshot-preview1 | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | `MIT` | `ccf3ec651a847eb01de73ccad15eb7d99f80485de043efb2f370cd654f4ea44b` | APACHE+MIT | std | none |
| `wasip2` | 1.0.4+wasi-0.2.12 | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | `MIT` | `b67efb37e106e55ce722a510d6b5f9c17f083e5fc79afc2badeb12cc313d9487` | APACHE+MIT | tools | none |
| `wayland-backend` | 0.3.17 | `MIT` | `MIT` | `38a91b4eaddff87b1cd1074985e3713da4af2c49742d1b356b2c01670a67a078` | MIT | tools | none |
| `wayland-client` | 0.31.15 | `MIT` | `MIT` | `e3c36a0f861ad76d0901f2800b46321410d9f73f2ea88aac0650d86c32688073` | MIT | tools | none |
| `wayland-csd-frame` | 0.3.0 | `MIT` | `MIT` | `625c5029dbd43d25e6aa9615e88b829a5cad13b2819c4ae129fdbb7c31ab4c7e` | MIT | tools | none |
| `wayland-cursor` | 0.31.14 | `MIT` | `MIT` | `4a52d18780be9b1314328a3de5f930b73d2200112e3849ca6cb11822793fb34d` | MIT | tools | none |
| `wayland-protocols` | 0.32.13 | `MIT` | `MIT` | `23d0c813de3daa2ed6520af85a3bd49b0e722a3078506899aa9686fea58dc4b6` | MIT | tools | none |
| `wayland-protocols-plasma` | 0.3.12 | `MIT` | `MIT` | `2b6d8cf1eb2c1c31ed1f5643c88a6e53538129d4af80030c8cabd1f9fa884d91` | MIT | tools | none |
| `wayland-protocols-wlr` | 0.3.12 | `MIT` | `MIT` | `eb04e52f7836d7c7976c78ca0250d61e33873c34156a2a1fc9474828ec268234` | MIT | tools | none |
| `wayland-scanner` | 0.31.11 | `MIT` | `MIT` | `338e30461b3a2b67d70eb30a6d89f8e0c93a833e07d2ae89085cd070c4a00ac0` | MIT | tools | none |
| `wayland-sys` | 0.31.11 | `MIT` | `MIT` | `d8eab23fefc9e41f8e841df4a9c707e8a8c4ed26e944ef69297184de2785e3be` | MIT | tools | none |
| `winapi-util` | 0.1.11 | `Unlicense OR MIT` | `MIT` | `c2a7b1c03c876122aa43f3020e6c3c3ee5c05081c9a00739faf7503aeba10d22` | MIT | tools | none |
| `winapi-util` | 0.1.5 | `Unlicense/MIT` | `MIT` | `70ec6ce85bb158151cae5e5c87f95a8e97d2c0c4b001223f33a334e3ce5de178` | MIT | xtask | none |
| `winnow` | 0.7.13 | `MIT` | `MIT` | `21a0236b59786fed61e2a80582dd500fe61f18b5dca67a4a067d0bc9039339cf` | MIT | kernel | none |
| `winnow` | 1.0.5 | `MIT` | `MIT` | `8c3b93199df0ab874cdf0c6a94f0a0dc3423fe41f1cafb62b8bd7b1deb277aef` | MIT | tools | none |
| `wit-bindgen` | 0.57.1 | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | `MIT` | `1ebf944e87a7c253233ad6766e082e3cd714b5d03812acc24c318f549614536e` | APACHE+MIT | tools | none |
| `x11-dl` | 2.21.0 | `MIT` | `MIT` | `38735924fedd5314a6e548792904ed8c6de6636285cb9fec04d5b1db85c1516f` | MIT | tools | none |
| `x25519-dalek` | 2.0.1 | `BSD-3-Clause` | `BSD-3-Clause` | `c7e468321c81fb07fa7f4c636c3972b9100f0346e5b6a9f2bd0603a52f7ed277` | BSD | kernel+std+tools | none |
| `x25519-dalek` | 3.0.0 | `BSD-3-Clause` | `BSD-3-Clause` | `e7e8131a03190127fb2263afc72b322ecadae46b6ff8c6f399ff5d02f5559af6` | BSD | std | none |
| `x86` | 0.52.0 | `MIT` | `MIT` | `2781db97787217ad2a2845c396a5efe286f87467a5810836db6d74926e94a385` | MIT | kernel | none |
| `xcursor` | 0.3.12 | `MIT` | `MIT` | `083a6e8d274c0502e7dc9b37f9bc26fdaf666efc9002c38815ea50d19a179aac` | MIT | tools | none |
| `xkbcommon-dl` | 0.4.2 | `MIT` | `MIT` | `d039de8032a9a8856a6be89cea3e5d12fdd82306ab7c94d74e6deab2460651c5` | MIT | tools | none |
| `xkeysym` | 0.2.1 | `MIT OR Apache-2.0 OR Zlib` | `MIT` | `b9cc00251562a284751c9973bace760d86c0276c471b4be569fe6b068ee97a56` | APACHE+MIT+ZLIB | tools | none |
| `xml-rs` | 0.8.29 | `MIT` | `MIT` | `e450f9b2ed1dff33c94c12589a87338689467b9c4f5d8a5710bd09a847d2c8a7` | MIT | tools | none |
| `zerocopy` | 0.8.27 | `BSD-2-Clause OR Apache-2.0 OR MIT` | `MIT` | `0894878a5fa3edfd6da3f88c4805f4c8558e2b996227a3d864f47fe11e38282c` | APACHE+BSD+MIT | kernel | none |
| `zerocopy` | 0.8.66 | `BSD-2-Clause OR Apache-2.0 OR MIT` | `MIT` | `cba8a86aee14fc8cc6c208af60854b3d4ab7185a9a369a12c648faa2716ff42a` | APACHE+BSD+MIT | tools | none |
| `zerocopy-derive` | 0.8.27 | `BSD-2-Clause OR Apache-2.0 OR MIT` | `MIT` | `88d2b8d9c68ad2b9e4340d7832716a4d21a22a1154777ad56ea55c51a9cf3831` | APACHE+BSD+MIT | kernel | none |
| `zerocopy-derive` | 0.8.66 | `BSD-2-Clause OR Apache-2.0 OR MIT` | `MIT` | `f89bca3b96ceb3cfcb4572790402f977442270d252b9a8504ebc258760c55f94` | APACHE+BSD+MIT | tools | none |
| `zip` | 2.6.1 | `MIT` | `MIT` | `1dcb24d0152526ae49b9b96c1dcf71850ca1e0b882e4e28ed898a93c41334744` | MIT | std | none |
| `zlib-rs` | 0.6.10 | `Zlib` | `Zlib` | `7e4ed0bf7436019eef56a2c8f4a7a7b420b63852ef94040b93a82877682feb14` | ZLIB | std | none |
| `zlib-rs` | 0.6.9 | `Zlib` | `Zlib` | `aa76918995d776d9dd34d371030be228d021137449771493d56e29f77e4148ac` | ZLIB | std | none |
| `zmij` | 1.0.23 | `MIT` | `MIT` | `29666d0abbfad1e3dc4dcf6144730dd3a3ab225bbbdac83319345b1b44ccfc1b` | MIT | std+tools | none |
| `zune-core` | 0.5.4 | `MIT OR Apache-2.0 OR Zlib` | `MIT` | `c1a65ee146f41cb456b005bc898af3ab1495ded4ee61ac3637103f40ccacac18` | APACHE+MIT+ZLIB | std | none |
| `zune-jpeg` | 0.5.15 | `MIT OR Apache-2.0 OR Zlib` | `MIT` | `27bc9d5b815bc103f142aa054f561d9187d191692ec7c2d1e2b4737f8dbd7296` | APACHE+MIT+ZLIB | std | none |

### Optional copyleft alternatives (not elected)

These crates offer a copyleft option beside a permissive one.  r9 elects the permissive option, so none of these crates is a copyleft dependency:

| Crate | Version | Expression | Elected | Unelected alternative | Scope |
|---|---|---|---|---|---|
| `r-efi` | 5.3.0 | `MIT OR Apache-2.0 OR LGPL-2.1-or-later` | `MIT` | `LGPL-2.1-or-later` | tools |
| `r-efi` | 7.2.0 | `MIT OR Apache-2.0 OR LGPL-2.1-or-later` | `MIT` | `LGPL-2.1-or-later` | tools |

### Notices

#### NOTICE — `cfg_aliases` 0.2.2 (`NOTICES.md`)

sha256 `1e2b7ade3fb228130408b9990cae6a7618eb314c75aa0b164bfe485d9d9756ee`

```text
# 3rd Party Notices

The `cfg_aliases!` macro uses a lot of the code from [`tectonic_cfg_support::target_cfg!`] macro which is under the following license:

[`tectonic_cfg_support::target_cfg!`]: https://github.com/tectonic-typesetting/tectonic/blob/f2439b936470ad27bdf92882064bc4702ee01899/cfg_support/src/lib.rs#L166

    tectonic_cfg_support is licensed under the MIT License.

    Permission is hereby granted, free of charge, to any person obtaining a copy
    of this software and associated documentation files (the “Software”), to deal
    in the Software without restriction, including without limitation the rights
    to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
    copies of the Software, and to permit persons to whom the Software is
    furnished to do so, subject to the following conditions:

    The above copyright notice and this permission notice shall be included in all
    copies or substantial portions of the Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
    IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
    FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
    AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
    LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
    OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
    SOFTWARE.
---
```

### Required licence texts

The Apache License 2.0 text is reproduced in full above with `structured-zstd 0.4.4`.  The remaining elected licences follow; each block is the text as packaged by the named crate.  Each crate's own copyright line is part of its packaged licence file; the inventory records every crate's Cargo.lock checksum and the licence-file labels.

#### MIT

Text packaged by `aarch64-cpu` 11.2.0 (`LICENSE-MIT`).

```text
MIT License

Copyright (C) 2018-2023 by the respective authors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

#### BSD-3-Clause

Text packaged by `curve25519-dalek` 4.1.2 (`LICENSE`).

```text
Copyright (c) 2016-2021 isis agora lovecruft. All rights reserved.
Copyright (c) 2016-2021 Henry de Valence. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

1. Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright
notice, this list of conditions and the following disclaimer in the
documentation and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its
contributors may be used to endorse or promote products derived from
this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS
IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED
TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A
PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED
TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF
LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING
NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE. 

========================================================================

Portions of curve25519-dalek were originally derived from Adam Langley's
Go ed25519 implementation, found at <https://github.com/agl/ed25519/>,
under the following licence:

========================================================================

Copyright (c) 2012 The Go Authors. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

   * Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.
   * Redistributions in binary form must reproduce the above
copyright notice, this list of conditions and the following disclaimer
in the documentation and/or other materials provided with the
distribution.
   * Neither the name of Google Inc. nor the names of its
contributors may be used to endorse or promote products derived from
this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS
IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED
TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A
PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER
OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL,
EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO,
PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF
LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING
NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

#### ISC

Text packaged by `libloading` 0.8.9 (`LICENSE`).

```text
Copyright © 2015, Simonas Kazlauskas

Permission to use, copy, modify, and/or distribute this software for any purpose with or without
fee is hereby granted, provided that the above copyright notice and this permission notice appear
in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES WITH REGARD TO THIS
SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE
AUTHOR BE LIABLE FOR ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION OF CONTRACT,
NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF
THIS SOFTWARE.
```

#### Zlib

Text packaged by `foldhash` 0.1.5 (`LICENSE`).

```text
Copyright (c) 2024 Orson Peters

This software is provided 'as-is', without any express or implied warranty. In
no event will the authors be held liable for any damages arising from the use of
this software.

Permission is granted to anyone to use this software for any purpose, including
commercial applications, and to alter it and redistribute it freely, subject to
the following restrictions:

1. The origin of this software must not be misrepresented; you must not claim
    that you wrote the original software. If you use this software in a product,
    an acknowledgment in the product documentation would be appreciated but is
    not required.

2. Altered source versions must be plainly marked as such, and must not be
    misrepresented as being the original software.

3. This notice may not be removed or altered from any source distribution.
```

#### 0BSD

Text packaged by `managed` 0.8.0 (`LICENSE-0BSD.txt`).

```text
Copyright (C) 2017 whitequark@whitequark.org

Permission to use, copy, modify, and/or distribute this software for
any purpose with or without fee is hereby granted.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN
AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT
OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
```

#### Unicode-3.0

Text packaged by `unicode-ident` 1.0.19 (`LICENSE-UNICODE`).

```text
UNICODE LICENSE V3

COPYRIGHT AND PERMISSION NOTICE

Copyright © 1991-2023 Unicode, Inc.

NOTICE TO USER: Carefully read the following legal agreement. BY
DOWNLOADING, INSTALLING, COPYING OR OTHERWISE USING DATA FILES, AND/OR
SOFTWARE, YOU UNEQUIVOCALLY ACCEPT, AND AGREE TO BE BOUND BY, ALL OF THE
TERMS AND CONDITIONS OF THIS AGREEMENT. IF YOU DO NOT AGREE, DO NOT
DOWNLOAD, INSTALL, COPY, DISTRIBUTE OR USE THE DATA FILES OR SOFTWARE.

Permission is hereby granted, free of charge, to any person obtaining a
copy of data files and any associated documentation (the "Data Files") or
software and any associated documentation (the "Software") to deal in the
Data Files or Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, and/or sell
copies of the Data Files or Software, and to permit persons to whom the
Data Files or Software are furnished to do so, provided that either (a)
this copyright and permission notice appear with all copies of the Data
Files or Software, or (b) this copyright and permission notice appear in
associated Documentation.

THE DATA FILES AND SOFTWARE ARE PROVIDED "AS IS", WITHOUT WARRANTY OF ANY
KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT OF
THIRD PARTY RIGHTS.

IN NO EVENT SHALL THE COPYRIGHT HOLDER OR HOLDERS INCLUDED IN THIS NOTICE
BE LIABLE FOR ANY CLAIM, OR ANY SPECIAL INDIRECT OR CONSEQUENTIAL DAMAGES,
OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS,
WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION,
ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THE DATA
FILES OR SOFTWARE.

Except as contained in this notice, the name of a copyright holder shall
not be used in advertising or otherwise to promote the sale, use or other
dealings in these Data Files or Software without prior written
authorization of the copyright holder.
```

#### bzip2-1.0.6

Text packaged by `libbz2-rs-sys` 0.2.7 (`LICENSE`).

```text

--------------------------------------------------------------------------

The original program, "bzip2", the associated library "libbzip2", and all
documentation, are

Copyright (C) 1996-2021 Julian R Seward.
Copyright (C) 2019-2020 Federico Mena Quintero
Copyright (C) 2021 Micah Snyder

This Rust translation, "libbzip2-rs" is a derived work based on "bzip2" and
"libbzip2", and is Copyright (C) 2024-2025 Trifecta Tech Foundation and contributors

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions
are met:

1. Redistributions of source code must retain the above copyright
   notice, this list of conditions and the following disclaimer.

2. The origin of this software must not be misrepresented; you must
   not claim that you wrote the original software.  If you use this
   software in a product, an acknowledgment in the product
   documentation would be appreciated but is not required.

3. Altered source versions must be plainly marked as such, and must
   not be misrepresented as being the original software.

4. The name of the author may not be used to endorse or promote
   products derived from this software without specific prior written
   permission.

THIS SOFTWARE IS PROVIDED BY THE AUTHOR ``AS IS'' AND ANY EXPRESS
OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
ARE DISCLAIMED.  IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY
DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE
GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY,
WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING
NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

Julian Seward, jseward@acm.org
bzip2/libbzip2 version 1.1.0 of 6 September 2010

--------------------------------------------------------------------------
```

#### CC0-1.0

Text packaged by `blake3` 1.8.7 (`LICENSE_CC0`).

```text
Creative Commons Legal Code

CC0 1.0 Universal

    CREATIVE COMMONS CORPORATION IS NOT A LAW FIRM AND DOES NOT PROVIDE
    LEGAL SERVICES. DISTRIBUTION OF THIS DOCUMENT DOES NOT CREATE AN
    ATTORNEY-CLIENT RELATIONSHIP. CREATIVE COMMONS PROVIDES THIS
    INFORMATION ON AN "AS-IS" BASIS. CREATIVE COMMONS MAKES NO WARRANTIES
    REGARDING THE USE OF THIS DOCUMENT OR THE INFORMATION OR WORKS
    PROVIDED HEREUNDER, AND DISCLAIMS LIABILITY FOR DAMAGES RESULTING FROM
    THE USE OF THIS DOCUMENT OR THE INFORMATION OR WORKS PROVIDED
    HEREUNDER.

Statement of Purpose

The laws of most jurisdictions throughout the world automatically confer
exclusive Copyright and Related Rights (defined below) upon the creator
and subsequent owner(s) (each and all, an "owner") of an original work of
authorship and/or a database (each, a "Work").

Certain owners wish to permanently relinquish those rights to a Work for
the purpose of contributing to a commons of creative, cultural and
scientific works ("Commons") that the public can reliably and without fear
of later claims of infringement build upon, modify, incorporate in other
works, reuse and redistribute as freely as possible in any form whatsoever
and for any purposes, including without limitation commercial purposes.
These owners may contribute to the Commons to promote the ideal of a free
culture and the further production of creative, cultural and scientific
works, or to gain reputation or greater distribution for their Work in
part through the use and efforts of others.

For these and/or other purposes and motivations, and without any
expectation of additional consideration or compensation, the person
associating CC0 with a Work (the "Affirmer"), to the extent that he or she
is an owner of Copyright and Related Rights in the Work, voluntarily
elects to apply CC0 to the Work and publicly distribute the Work under its
terms, with knowledge of his or her Copyright and Related Rights in the
Work and the meaning and intended legal effect of CC0 on those rights.

1. Copyright and Related Rights. A Work made available under CC0 may be
protected by copyright and related or neighboring rights ("Copyright and
Related Rights"). Copyright and Related Rights include, but are not
limited to, the following:

  i. the right to reproduce, adapt, distribute, perform, display,
     communicate, and translate a Work;
 ii. moral rights retained by the original author(s) and/or performer(s);
iii. publicity and privacy rights pertaining to a person's image or
     likeness depicted in a Work;
 iv. rights protecting against unfair competition in regards to a Work,
     subject to the limitations in paragraph 4(a), below;
  v. rights protecting the extraction, dissemination, use and reuse of data
     in a Work;
 vi. database rights (such as those arising under Directive 96/9/EC of the
     European Parliament and of the Council of 11 March 1996 on the legal
     protection of databases, and under any national implementation
     thereof, including any amended or successor version of such
     directive); and
vii. other similar, equivalent or corresponding rights throughout the
     world based on applicable law or treaty, and any national
     implementations thereof.

2. Waiver. To the greatest extent permitted by, but not in contravention
of, applicable law, Affirmer hereby overtly, fully, permanently,
irrevocably and unconditionally waives, abandons, and surrenders all of
Affirmer's Copyright and Related Rights and associated claims and causes
of action, whether now known or unknown (including existing as well as
future claims and causes of action), in the Work (i) in all territories
worldwide, (ii) for the maximum duration provided by applicable law or
treaty (including future time extensions), (iii) in any current or future
medium and for any number of copies, and (iv) for any purpose whatsoever,
including without limitation commercial, advertising or promotional
purposes (the "Waiver"). Affirmer makes the Waiver for the benefit of each
member of the public at large and to the detriment of Affirmer's heirs and
successors, fully intending that such Waiver shall not be subject to
revocation, rescission, cancellation, termination, or any other legal or
equitable action to disrupt the quiet enjoyment of the Work by the public
as contemplated by Affirmer's express Statement of Purpose.

3. Public License Fallback. Should any part of the Waiver for any reason
be judged legally invalid or ineffective under applicable law, then the
Waiver shall be preserved to the maximum extent permitted taking into
account Affirmer's express Statement of Purpose. In addition, to the
extent the Waiver is so judged Affirmer hereby grants to each affected
person a royalty-free, non transferable, non sublicensable, non exclusive,
irrevocable and unconditional license to exercise Affirmer's Copyright and
Related Rights in the Work (i) in all territories worldwide, (ii) for the
maximum duration provided by applicable law or treaty (including future
time extensions), (iii) in any current or future medium and for any number
of copies, and (iv) for any purpose whatsoever, including without
limitation commercial, advertising or promotional purposes (the
"License"). The License shall be deemed effective as of the date CC0 was
applied by Affirmer to the Work. Should any part of the License for any
reason be judged legally invalid or ineffective under applicable law, such
partial invalidity or ineffectiveness shall not invalidate the remainder
of the License, and in such case Affirmer hereby affirms that he or she
will not (i) exercise any of his or her remaining Copyright and Related
Rights in the Work or (ii) assert any associated claims and causes of
action with respect to the Work, in either case contrary to Affirmer's
express Statement of Purpose.

4. Limitations and Disclaimers.

 a. No trademark or patent rights held by Affirmer are waived, abandoned,
    surrendered, licensed or otherwise affected by this document.
 b. Affirmer offers the Work as-is and makes no representations or
    warranties of any kind concerning the Work, express, implied,
    statutory or otherwise, including without limitation warranties of
    title, merchantability, fitness for a particular purpose, non
    infringement, or the absence of latent or other defects, accuracy, or
    the present or absence of errors, whether or not discoverable, all to
    the greatest extent permissible under applicable law.
 c. Affirmer disclaims responsibility for clearing rights of other persons
    that may apply to the Work or any use thereof, including without
    limitation any person's Copyright and Related Rights in the Work.
    Further, Affirmer disclaims responsibility for obtaining any necessary
    consents, permissions or other rights required for any use of the
    Work.
 d. Affirmer understands and acknowledges that Creative Commons is not a
    party to this document and has no duty or obligation with respect to
    this CC0 or use of the Work.
```

#### Apache-2.0 WITH LLVM-exception

The Apache-2.0 terms above apply, with this exception text packaged by `target-lexicon` 0.13.3 (`LICENSE`):

```text
LLVM Exceptions to the Apache 2.0 License ----

As an exception, if, as a result of your compiling your source code, portions
of this Software are embedded into an Object form of such source code, you
may redistribute such embedded portions in such Object form without complying
with the conditions of Sections 4(a), 4(b) and 4(d) of the License.

In addition, if you combine or link compiled forms of this Software with
software that is licensed under the GPLv2 ("Combined Software") and if a
court of competent jurisdiction determines that the patent provision (Section
3), the indemnity provision (Section 9) or other Section of the License
conflicts with the conditions of the GPLv2, you may retroactively and
prospectively choose to deem waived or otherwise exclude such Section(s) of
the License, but only in their entirety and only with respect to the Combined
Software.
```

<!-- END GENERATED LICENCE INVENTORY: audit_licenses.py -->

## Shipping note

The release step must stage this file beside every binary or image it
produces.  The image half is 13-08/13-09's; until those stages carry it, a
manual release is not compliant with D-23.  When another third-party
component enters a shipped artifact, its licence and notice join this file
in the same commit that adds the dependency.
