/** Server code reached from a shared page. The app has no database: only the API. */
const refuse = () => { throw new Error('no database in the app window'); };
export const pool = new Proxy({}, { get: () => refuse });
export const prisma = pool;
export const db = pool;
export default pool;

/** Node's crypto, reached from the same server code. */
export const createHash = refuse;
export const randomUUID = () => crypto.randomUUID();
export const randomBytes = refuse;
export const createHmac = refuse;
export const timingSafeEqual = refuse;
export const Prisma = pool;
export const PrismaClient = class {};
