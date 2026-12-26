import { Box, RotateCcw } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import * as THREE from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import { GLTFLoader } from "three/examples/jsm/loaders/GLTFLoader.js";
import { OBJLoader } from "three/examples/jsm/loaders/OBJLoader.js";
import { STLLoader } from "three/examples/jsm/loaders/STLLoader.js";
import { Button } from "../ui/button";
import { useT } from "../useT";

function hasWebGlSupport(): boolean {
  if (typeof document === "undefined") return false;
  try {
    const canvas = document.createElement("canvas");
    return Boolean(canvas.getContext("webgl2") || canvas.getContext("webgl"));
  } catch {
    return false;
  }
}

function disposeObject3d(root: THREE.Object3D): void {
  root.traverse((obj) => {
    if (obj instanceof THREE.Mesh) {
      obj.geometry?.dispose();
      const materials = Array.isArray(obj.material) ? obj.material : [obj.material];
      for (const mat of materials) {
        if (!mat) continue;
        for (const val of Object.values(mat)) {
          if (val && typeof val === "object" && "dispose" in val && typeof val.dispose === "function") {
            (val as { dispose: () => void }).dispose();
          }
        }
        mat.dispose();
      }
    }
  });
}

export default function ThreeDViewer({
  name,
  buffer,
}: {
  name: string;
  buffer: ArrayBuffer;
}) {
  const t = useT();
  const hostRef = useRef<HTMLDivElement | null>(null);
  const resetFnRef = useRef<(() => void) | null>(null);
  const [wireframe, setWireframe] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [webglUnsupported, setWebglUnsupported] = useState(false);
  const rootObjRef = useRef<THREE.Object3D | null>(null);

  useEffect(() => {
    if (!rootObjRef.current) return;
    rootObjRef.current.traverse((obj) => {
      if (obj instanceof THREE.Mesh) {
        const materials = Array.isArray(obj.material) ? obj.material : [obj.material];
        for (const mat of materials) {
          if (mat && "wireframe" in mat) {
            (mat as THREE.MeshStandardMaterial).wireframe = wireframe;
          }
        }
      }
    });
  }, [wireframe]);

  useEffect(() => {
    const container = hostRef.current;
    if (!container) return;
    if (!hasWebGlSupport()) {
      setWebglUnsupported(true);
      return;
    }

    let alive = true;
    let rafId = 0;
    let renderer: THREE.WebGLRenderer | null = null;
    let controls: OrbitControls | null = null;
    let resizeObserver: ResizeObserver | null = null;
    const scene = new THREE.Scene();

    try {
      const width = Math.max(container.clientWidth, 320);
      const height = Math.max(container.clientHeight, 320);

      const camera = new THREE.PerspectiveCamera(45, width / height, 0.01, 2000);
      renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true });
      renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
      renderer.setSize(width, height);
      container.innerHTML = "";
      container.appendChild(renderer.domElement);

      controls = new OrbitControls(camera, renderer.domElement);
      controls.enableDamping = true;

      scene.add(new THREE.AmbientLight(0xffffff, 0.8));
      const keyLight = new THREE.DirectionalLight(0xffffff, 1.0);
      keyLight.position.set(5, 10, 7);
      scene.add(keyLight);
      const fillLight = new THREE.DirectionalLight(0xffffff, 0.4);
      fillLight.position.set(-5, -4, -6);
      scene.add(fillLight);

      const fitCamera = (obj: THREE.Object3D) => {
        const box = new THREE.Box3().setFromObject(obj);
        const size = box.getSize(new THREE.Vector3());
        const center = box.getCenter(new THREE.Vector3());
        obj.position.sub(center);
        const maxDim = Math.max(size.x, size.y, size.z, 0.1);
        const dist = maxDim * 1.9;
        const resetCam = () => {
          camera.position.set(dist * 0.8, dist * 0.6, dist);
          camera.lookAt(0, 0, 0);
          controls?.target.set(0, 0, 0);
          controls?.update();
        };
        resetFnRef.current = resetCam;
        resetCam();
      };

      const ext = name.split(".").pop()?.toLowerCase() ?? "";
      const defaultMaterial = new THREE.MeshStandardMaterial({
        color: 0xb8b2a6,
        roughness: 0.45,
        metalness: 0.15,
        wireframe,
      });

      const attachObject = (obj: THREE.Object3D) => {
        if (!alive) {
          disposeObject3d(obj);
          return;
        }
        rootObjRef.current = obj;
        scene.add(obj);
        fitCamera(obj);
      };

      if (ext === "obj") {
        const text = new TextDecoder("utf-8").decode(buffer);
        const obj = new OBJLoader().parse(text);
        obj.traverse((child) => {
          if (child instanceof THREE.Mesh && !child.material) {
            child.material = defaultMaterial.clone();
          }
        });
        attachObject(obj);
      } else if (ext === "stl") {
        const geom = new STLLoader().parse(buffer);
        geom.computeVertexNormals();
        const mesh = new THREE.Mesh(geom, defaultMaterial);
        attachObject(mesh);
      } else {
        const loader = new GLTFLoader();
        loader.parse(
          buffer,
          "",
          (gltf) => attachObject(gltf.scene),
          (err) => {
            if (alive) setError(err instanceof Error ? err.message : t.model3dParseError);
          },
        );
      }

      if (typeof ResizeObserver !== "undefined") {
        resizeObserver = new ResizeObserver(() => {
          if (!renderer || !container) return;
          const w = Math.max(container.clientWidth, 100);
          const h = Math.max(container.clientHeight, 240);
          camera.aspect = w / h;
          camera.updateProjectionMatrix();
          renderer.setSize(w, h);
        });
        resizeObserver.observe(container);
      }

      const animate = () => {
        if (!alive || !renderer) return;
        rafId = window.requestAnimationFrame(animate);
        controls?.update();
        renderer.render(scene, camera);
      };
      animate();
    } catch (e) {
      setError(e instanceof Error ? e.message : t.model3dInitError);
    }

    return () => {
      alive = false;
      if (rafId) window.cancelAnimationFrame(rafId);
      resizeObserver?.disconnect();
      controls?.dispose();
      if (rootObjRef.current) {
        disposeObject3d(rootObjRef.current);
        rootObjRef.current = null;
      }
      disposeObject3d(scene);
      if (renderer) {
        renderer.dispose();
        renderer.domElement.remove();
      }
      resetFnRef.current = null;
    };
  }, [name, buffer, t.model3dInitError, t.model3dParseError]);

  if (webglUnsupported) {
    return (
      <div className="flex flex-col items-center justify-center gap-2 p-8 text-center" data-testid="three-d-fallback">
        <Box className="size-8 text-mutedfg" aria-hidden="true" />
        <p className="text-sm font-medium text-fg">{name}</p>
        <p className="max-w-xs text-xs text-mutedfg">
          {t.model3dWebglRequired}
        </p>
      </div>
    );
  }

  if (error) {
    return (
      <div className="p-6 text-center text-xs text-mutedfg" data-testid="three-d-error">
        {error}
      </div>
    );
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col" data-testid="three-d-viewer">
      <div className="flex items-center gap-2 border-b border-border bg-surface2/40 px-3 py-1.5">
        <span className="inline-flex items-center gap-1.5 text-xs font-medium text-fg2">
          <Box className="size-3.5" aria-hidden="true" />
          {t.model3dLabel}
        </span>
        <div className="ml-auto flex items-center gap-1.5">
          <Button type="button" size="xs" variant={wireframe ? "default" : "outline"} onClick={() => setWireframe((w) => !w)}>
            {t.wireframe}
          </Button>
          <Button type="button" size="xs" variant="outline" onClick={() => resetFnRef.current?.()}>
            <RotateCcw className="size-3" aria-hidden="true" />
            {t.resetView}
          </Button>
        </div>
      </div>
      <div ref={hostRef} className="min-h-[340px] flex-1 bg-canvas" />
    </div>
  );
}
