/**
 * When in a frame things happen (the priority of useFrame; less is earlier, everything without one is 0). First the camera
 * goes where this frame is seen from, then it is decided who is drawn in full there, and only then does anything get
 * itself ready to be drawn: with either of them later, a frame would show the new view with the choice of the old one,
 * and on a slow machine, where the camera takes few and long steps, that is the full versions of a close view and the
 * whole room of a far one in one picture. (Below 0, so React Three Fiber goes on drawing by itself.)
 */
export const FRAME_ORDER = { camera: -2, detail: -1 } as const;
